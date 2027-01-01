//! Что показывает окно `--show` в данный момент: чистая модель, время передаётся снаружи.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant, SystemTime};

use untra_gfx::show::{Held, Marks, RawFrame, Ring, RingButton, Scene};
use untra_page::{ActionKind, ActionMark, MASK, MouseButton, PointerKind, WatchState};

/// След мыши и кольцо клика гаснут за это время.
const TRAIL: Duration = Duration::from_millis(500);
const RING: Duration = Duration::from_millis(400);
/// Отметки действий исчезают через столько после последней записи о них.
const GOING: Duration = Duration::from_secs(2);
const TYPED: Duration = Duration::from_millis(1500);
const SCROLL: Duration = Duration::from_millis(600);
/// Набора и клавиш на экране сразу и знаков во всей плашке: видно последнее.
const TYPED_COUNT: usize = 4;
const TYPED_MAX: usize = 48;
/// Столько действий помнит журнал страницы: пришло столько сразу — более ранние могли пропасть.
const JOURNAL: usize = 32;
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
    /// Отметки действий показываемой вкладки.
    doing: Doing,
}

/// Отметки действий на картинке; отличие от прошлых — повод перерисовать.
#[derive(Default, PartialEq)]
struct Doing {
    status: String,
    typed: String,
    scroll: Option<(i8, i8)>,
    held: Option<Held>,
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
    /// Адрес перехода, о котором страница ещё не знает.
    going: Option<(Instant, String)>,
    /// Набранное и клавиши: номер действия, срок и готовый текст.
    typed: VecDeque<(u64, Instant, String)>,
    scroll: Option<(Instant, (i8, i8))>,
    /// Последняя прокрутка журнала: номер действия и весь её сдвиг.
    scrolled: (u64, f32, f32),
    /// Нажатая кнопка; `true` — страница назвала её и среди нажатых.
    held: Option<(Held, bool)>,
    line: Line,
    /// С прошлого чтения журнала вкладку не скрывали.
    watched: bool,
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
    marks: Marks<'a>,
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
            marks: self.marks,
        }
    }
}

impl View {
    pub fn new() -> View {
        View { tabs: HashMap::new(), shown: None, place: Place { size: (0, 0), scale: 1.0 }, misfit: None, waiting: None, page_drawn: false, frames: 0, drawn: None, dirty: true, doing: Doing::default() }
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
        let mut doing = Doing::default();
        if size.0 == 0 || size.1 == 0 {
            // Окно свёрнуто: пропорций у него нет.
            (self.misfit, self.waiting) = (None, None);
        }
        if let Some(seen) = seen {
            let tab = self.tabs.entry(seen.id).or_default();
            self.dirty |= tab.take(now, seen.state);
            if let Some(shot) = seen.shot {
                self.frames += 1;
                self.dirty |= tab.show(now, shot, self.frames);
            }
            // Погасшее ещё раз перерисовывается: иначе последний след остался бы на картинке.
            moving = !tab.trail.is_empty() || !tab.rings.is_empty();
            self.dirty |= tab.fade(now);
            doing = tab.doing();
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
        self.dirty |= doing != self.doing;
        self.doing = doing;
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
            return Drawn { page: None, scale: self.place.scale, viewport: (0.0, 0.0), cursor: None, trail: Vec::new(), rings: Vec::new(), marks: Marks::default() };
        };
        Drawn {
            page: t.frame.as_ref(),
            scale: self.place.scale,
            viewport: t.state.viewport,
            cursor: t.state.cursor,
            trail: t.trail.iter().map(|&(at, x, y)| (x, y, age(now, at, TRAIL))).collect(),
            rings: t.rings.iter().map(|&(at, x, y, button)| Ring { x, y, age: age(now, at, RING), button }).collect(),
            marks: Marks { status: &self.doing.status, typed: &self.doing.typed, scroll: self.doing.scroll, held: self.doing.held },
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
    fn take(&mut self, now: Instant, state: WatchState) -> bool {
        let old = &self.state;
        let changed = !state.pointer.is_empty()
            || (old.cursor, old.viewport) != (state.cursor, state.viewport);
        for m in &state.pointer {
            self.trail.push_back((m.at, m.x, m.y));
            match m.kind {
                PointerKind::Down(b) => {
                    let button = ring_button(b);
                    self.rings.push((m.at, m.x, m.y, button));
                    self.held = Some((Held { x: m.x, y: m.y, button }, m.buttons != 0));
                }
                PointerKind::Up(b) => self.held = self.held.filter(|(h, _)| h.button != ring_button(b)),
                // Отпускание могло не дойти до страницы или выйти из кольца журнала.
                PointerKind::Move => self.held = self.held.filter(|(_, named)| !named || m.buttons != 0),
            }
        }
        if self.state.loading && !state.loading {
            self.going = None;
        }
        if state.actions.len() >= JOURNAL {
            self.line.lose();
        }
        let watched = std::mem::replace(&mut self.watched, true);
        for a in &state.actions {
            // У показываемой вкладки всё новое — с прошлого чтения, сколько бы ни считался кадр между ними.
            let ago = if watched { Duration::ZERO } else { SystemTime::now().duration_since(a.at).unwrap_or_default() };
            self.act(now, a, ago);
        }
        self.line.follow(&state);
        self.state = state;
        changed
    }

    /// Действие из журнала, случившееся `ago` назад.
    fn act(&mut self, now: Instant, a: &ActionMark, ago: Duration) {
        let until = |life: Duration| life.checked_sub(ago).filter(|l| !l.is_zero()).map(|l| now + l);
        let text = match &a.kind {
            ActionKind::Navigate(url) => {
                self.going = until(GOING).map(|t| (t, address(url)));
                self.line.moved = true;
                return;
            }
            ActionKind::Scroll { dx, dy } => {
                let (id, x, y) = std::mem::replace(&mut self.scrolled, (a.id, *dx, *dy));
                let (x, y) = if id == a.id { (dx - x, dy - y) } else { (*dx, *dy) };
                if (x, y) != (0.0, 0.0) {
                    self.scroll = until(SCROLL).map(|t| (t, (sign(x), sign(y))));
                }
                return;
            }
            // Нажатие рисуют кольцо и удержание.
            ActionKind::Click { .. } => {
                self.line.leave();
                return;
            }
            ActionKind::Text(t) if t == MASK => {
                self.line.leave();
                MASK.to_string()
            }
            ActionKind::Text(t) => format!("«{}»", self.line.text(a.id, t)),
            ActionKind::Key(name) => {
                if matches!(&**name, "Enter" | "Tab")
                    && let Some((id, whole)) = self.line.ended()
                    && let Some(t) = self.typed.iter_mut().find(|t| t.0 == id)
                {
                    t.2 = format!("«{whole}»");
                }
                format!("[{}]", clean(&self.line.key(name), TYPED_MAX))
            }
        };
        self.typed.retain(|t| t.0 != a.id);
        if let Some(t) = until(TYPED) {
            self.typed.push_back((a.id, t, text));
        }
        while self.typed.len() > TYPED_COUNT {
            self.typed.pop_front();
        }
    }

    /// Отметки действий сейчас; отжившее уже убрал [`Tab::fade`].
    fn doing(&self) -> Doing {
        let (what, url) = match &self.going {
            _ if self.state.loading => match self.state.in_flight {
                0 => ("загрузка".to_string(), address(&self.state.url)),
                n => (format!("загрузка, запросов: {n}"), address(&self.state.url)),
            },
            Some((_, url)) => ("переход".to_string(), url.clone()),
            None => Default::default(),
        };
        let typed: Vec<&str> = self.typed.iter().map(|t| &*t.2).collect();
        Doing {
            status: if url.is_empty() { what } else { format!("{what} — {url}") },
            typed: last(&typed.join(" "), TYPED_MAX),
            scroll: self.scroll.map(|s| s.1),
            held: self.held.map(|h| h.0),
        }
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
        self.watched = false;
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
        self.going = self.going.take().filter(|g| now < g.0);
        self.typed.retain(|t| now < t.1);
        self.scroll = self.scroll.filter(|s| now < s.0);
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

fn ring_button(b: MouseButton) -> RingButton {
    match b {
        MouseButton::Left => RingButton::Left,
        MouseButton::Right => RingButton::Right,
        _ => RingButton::Other,
    }
}

/// Не число — 0.
fn sign(v: f32) -> i8 {
    i8::from(v > 0.0) - i8::from(v < 0.0)
}

/// Последние `max` знаков.
fn last(text: &str, max: usize) -> String {
    match text.chars().count().checked_sub(max).filter(|&n| n > 0) {
        Some(n) => ['…'].into_iter().chain(text.chars().skip(n)).collect(),
        None => text.into(),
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

/// Что набрано в поле до сих пор: журнал рвёт набор клавишами, а часть адреса скрыта и в следующем куске. О поле и
/// месте курсора в нём журнал не говорит, поэтому при сомнении скрывается больше.
#[derive(Default)]
struct Line {
    /// Набор, который ещё продолжается: номер действия и его текст.
    entry: Option<(u64, String)>,
    /// До него что-то набирали; дальше — о том, что набрано до него.
    typed: bool,
    /// Последнее слово; пробелы за ним могли стереть.
    word: String,
    /// Есть скрытое: если набор не окончен и если окончен.
    open: bool,
    shut: bool,
    /// Есть слово, похожее на адрес без схемы.
    dotted: bool,
    /// Набор окончен: Enter, щелчок или поле пароля после него.
    closed: bool,
    /// Выделено всё: следующий набор или стирание заменит строку.
    all: bool,
    /// Адрес страницы при последнем наборе и был ли с тех пор переход.
    url: String,
    moved: bool,
}

impl Line {
    /// Набор `raw` действия `id` для показа.
    fn text(&mut self, id: u64, raw: &str) -> String {
        if self.entry.as_ref().is_none_or(|e| e.0 != id) {
            self.finish();
            if self.all {
                *self = Line::default();
            }
        }
        self.entry = Some((id, raw.into()));
        self.shown(raw, false)
    }

    /// Продолжаемый набор, если он на этом окончен.
    fn ended(&self) -> Option<(u64, String)> {
        self.entry.as_ref().map(|(id, raw)| (*id, self.shown(raw, true)))
    }

    /// Клавиша после набора; возврат — её имя для показа.
    fn key(&mut self, name: &str) -> String {
        self.finish();
        let all = std::mem::take(&mut self.all);
        // Alt с буквой на части раскладок вводит знак.
        let letter = name.strip_prefix("Alt+").is_some_and(|c| c.chars().count() == 1);
        let shown = if letter && self.open { "Alt+…".into() } else { name.into() };
        match name {
            "Tab" => *self = Line::default(),
            "Backspace" | "Delete" if all => *self = Line::default(),
            "Control+a" | "Meta+a" => self.all = true,
            _ => self.closed = name == "Enter",
        }
        shown
    }

    /// Щелчок или набор в поле пароля: скорее всего, поле уже другое.
    fn leave(&mut self) {
        self.finish();
        (self.closed, self.all) = (true, false);
    }

    /// Часть действий пропала: что набрано, неизвестно.
    fn lose(&mut self) {
        self.finish();
        (self.typed, self.open, self.shut) = (true, true, true);
    }

    /// Новый документ — новые поля. Ссылка внутри документа, неудачный переход и загрузка файла поля не меняют.
    fn follow(&mut self, state: &WatchState) {
        let page = |url: &str| url.split('#').next().unwrap_or_default().to_string();
        self.moved |= state.loading;
        if state.actions.iter().any(|a| matches!(&a.kind, ActionKind::Text(t) if t != MASK)) {
            (self.url, self.moved) = (page(&state.url), state.loading);
        } else if self.moved && !state.loading && page(&state.url) != self.url {
            *self = Line::default();
        }
    }

    /// Слова `raw`; первое продолжает прежний набор, если перед ним нет пробела (`true`).
    fn words(&self, raw: &str) -> Vec<(bool, String)> {
        let apart = !self.typed || raw.starts_with(char::is_whitespace);
        clean(raw, PROSE_MAX).split(' ').enumerate().map(|(i, w)| (i == 0 && !apart, w.to_string())).collect()
    }

    fn shown(&self, raw: &str, ended: bool) -> String {
        let words = self.words(raw);
        let count = words.len();
        let ended = |i: usize| ended || i + 1 < count || raw.ends_with(char::is_whitespace);
        let show = |(i, (joined, w)): (usize, &(bool, String))| {
            let whole = format!("{}{w}", self.word);
            let hidden = *joined
                && !w.is_empty()
                && if self.closed { self.shut || typed_word(&whole, true, false).1 } else { self.open || typed_word(&whole, ended(i), self.dotted).1 };
            if hidden { "…".to_string() } else { typed_word(w, ended(i), false).0 }
        };
        words.iter().enumerate().map(show).collect::<Vec<_>>().join(" ")
    }

    /// Набор прерван: он становится прежним.
    fn finish(&mut self) {
        let Some((_, raw)) = self.entry.take() else { return };
        for (joined, w) in self.words(&raw).into_iter().filter(|(_, w)| !w.is_empty()) {
            let whole = if joined { format!("{}{w}", self.word) } else { w };
            self.open |= typed_word(&whole, false, self.dotted).1;
            self.shut |= typed_word(&whole, true, false).1;
            self.dotted |= whole.contains(['.', '/']);
            self.word = whole;
        }
        // Конец длинного набора журнал заменяет «…».
        if raw.ends_with('…') || self.word.len() > PROSE_MAX {
            (self.open, self.shut) = (true, true);
            self.word.clear();
        }
        (self.typed, self.closed) = (true, false);
    }
}

/// Набираемое слово для показа и скрыто ли в нём что-то. `ended` — слово окончено; `dotted` — перед ним мог быть адрес.
/// До конца слова или имени сервера не видно ничего, что ещё может оказаться логином или паролем.
fn typed_word(w: &str, ended: bool, dotted: bool) -> (String, bool) {
    if let Some(end) = opaque(w) {
        return (w[..end].into(), true);
    }
    if let Some(at) = w.find("://") {
        let (from, rest) = (scheme(w, at), at + 3);
        let before = &w[..from];
        if before.trim_end_matches(':').contains(':') {
            return ("…".into(), true);
        }
        let cut = format!("{}…", &w[..rest]);
        // Лишние косые черты перед именем сервера браузер пропускает.
        let server = w[rest..].trim_start_matches(['/', '\\']);
        let end = server.find(['/', '?', '#']);
        let url = address(&w[from..]);
        if server.is_empty() || url.is_empty() || (end.is_none() && !ended) {
            return (cut, true);
        }
        // Адрес внутри пути — без его имени сервера: там тоже может быть логин.
        let inner = url.match_indices("://").nth(1).map(|(i, m)| i + m.len());
        let url = inner.map_or(url.clone(), |i| format!("{}…", &url[..i]));
        let login = server[..end.unwrap_or(server.len())].contains('@');
        let hidden = login || url.contains('…');
        return (format!("{before}{url}"), hidden);
    }
    let query = w.find(['?', '#']).filter(|&at| at + 1 < w.len() && (dotted || w[..at].contains(['.', '/', ':']) || w[at..].contains('=')));
    // `логин:пароль@сервер` без схемы, `//логин@сервер`.
    let login = [w.find(':').map(|i| i + 1), w.find("//").map(|i| i + 2)].into_iter().flatten().min().filter(|&i| i < w.len());
    if let Some(from) = login {
        if let Some(at) = w.rfind('@').filter(|&at| at >= from) {
            let server = &w[at + 1..];
            let known = ended || server.contains(['/', '?', '#']);
            return (if known { format!("…@{}", hide_values(server)) } else { "…".into() }, true);
        }
        if !ended && query.is_none_or(|at| at > from) {
            return (format!("{}…", &w[..from]), true);
        }
    }
    if query.is_some() { (hide_values(w), true) } else { (w.into(), false) }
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

/// Начало схемы адреса, у которого `://` — с байта `at`.
fn scheme(w: &str, at: usize) -> usize {
    w[..at].rfind(|c: char| !(c.is_ascii_alphanumeric() || "+-.".contains(c))).map_or(0, |i| i + w[i..].chars().next().map_or(1, char::len_utf8))
}

/// Конец схемы адреса без иерархии, если за ней что-то есть.
fn opaque(w: &str) -> Option<usize> {
    let lower = w.to_ascii_lowercase();
    let end = |name: &str| lower.find(name).map(|at| at + name.len()).filter(|&end| end < w.len());
    let first = ["data:", "javascript:", "blob:"].into_iter().filter_map(end).min()?;
    w.find("://").is_none_or(|at| first <= at).then_some(first)
}

fn word(w: &str) -> String {
    if let Some(end) = opaque(w) {
        return w[..end].into();
    }
    if let Some(at) = w.find("://") {
        let from = scheme(w, at);
        return format!("{}{}", &w[..from], address(&w[from..]));
    }
    let lower = w.to_ascii_lowercase();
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
    /// Действия, случившиеся сейчас; `id` — номера подряд от `first`.
    fn acts(first: u64, kinds: &[ActionKind]) -> WatchState {
        let actions: Vec<ActionMark> = (first..).zip(kinds).map(|(n, kind)| ActionMark { seq: n, id: n, at: SystemTime::now(), kind: kind.clone() }).collect();
        WatchState { seq: first + actions.len() as u64 - 1, actions, ..state(1) }
    }

    /// Состояние без новых записей журнала после `s`.
    fn after(s: &WatchState) -> WatchState {
        WatchState { actions: Vec::new(), pointer: Vec::new(), ..s.clone() }
    }

    fn text(s: &str) -> ActionKind {
        ActionKind::Text(s.into())
    }

    /// Вкладка с кадром, и всё уже нарисовано.
    fn ready(t: Instant) -> View {
        let mut v = View::new();
        v.step(t, SIZE, seen(state(1)));
        v.step(t + ms(50), SIZE, with_frame(1, ms(1)));
        assert_eq!(v.step(t + ms(200), SIZE, seen(state(1))), Step { aspect: None, ask: None, draw: false, wake: IDLE });
        v
    }

    #[test]
    fn actions_draw_themselves_and_ask_no_frames() {
        let t = Instant::now();
        let mut v = ready(t);
        let s = acts(1, &[ActionKind::Navigate("https://h.test/a".into()), text("кот"), ActionKind::Key("Enter".into()), ActionKind::Scroll { dx: 0.0, dy: 120.0 }]);
        let step = v.step(t + ms(1000), SIZE, seen(s.clone()));
        assert_eq!((step.ask, step.draw), (None, true));
        assert_eq!(v.draw(t).marks, Marks { status: "переход — https://h.test/a", typed: "«кот» [Enter]", scroll: Some((0, 1)), held: None });
        // Каждая отметка уходит в свой срок и рисует картинку ещё раз; между сроками зритель спит.
        let mut draws = Vec::new();
        for n in 1..300 {
            let step = v.step(t + ms(1000 + n * 10), SIZE, seen(after(&s)));
            assert_eq!((step.ask, step.wake), (None, IDLE), "{n}");
            if step.draw {
                draws.push(n * 10);
            }
        }
        // Действия записаны чуть раньше, чем прочитаны.
        assert!(matches!(draws[..], [400..=600, 1300..=1500, 1800..=2000]), "{draws:?}");
        assert_eq!(v.draw(t).marks, Marks::default());
    }

    #[test]
    fn typing_goes_on_in_one_plate() {
        let t = Instant::now();
        let mut v = ready(t);
        let mut s = acts(1, &[text("к")]);
        for (n, typed) in ["к", "ко", "кот"].into_iter().enumerate() {
            s.seq = n as u64 + 1;
            (s.actions[0].seq, s.actions[0].kind) = (s.seq, text(typed));
            // Второе и третье чтение — позже срока первой буквы.
            v.step(t + ms(1000 + 900 * n as u64), SIZE, seen(s.clone()));
            assert_eq!(v.draw(t).marks.typed, format!("«{typed}»"));
        }
        v.step(t + ms(2800 + 1500), SIZE, seen(after(&s)));
        assert_eq!(v.draw(t).marks.typed, "");
        // Видно последнее: и по числу действий, и по знакам.
        let many: Vec<ActionKind> = (0..9).map(|n| ActionKind::Key(format!("F{n}"))).collect();
        v.step(t + ms(5000), SIZE, seen(acts(10, &many)));
        assert_eq!(v.draw(t).marks.typed, "[F5] [F6] [F7] [F8]");
        v.step(t + ms(8000), SIZE, seen(acts(30, &[text(&format!("{}конец", "я".repeat(150)))])));
        let typed = v.draw(t).marks.typed;
        assert!(typed.starts_with("…яя") && typed.ends_with("яконец»") && typed.chars().count() == TYPED_MAX + 1, "{typed}");
    }

    #[test]
    fn the_arrow_follows_the_last_scroll() {
        let t = Instant::now();
        let mut v = ready(t);
        let mut s = acts(1, &[ActionKind::Scroll { dx: 0.0, dy: 300.0 }]);
        // Одно действие журнала: сдвиг накапливается, направление — по приращению.
        for (n, (dx, dy, way)) in [(0.0, 300.0, (0, 1)), (0.0, 200.0, (0, -1)), (50.0, 200.0, (1, 0)), (50.0, 200.0, (1, 0))].into_iter().enumerate() {
            s.seq = n as u64 + 1;
            (s.actions[0].seq, s.actions[0].kind) = (s.seq, ActionKind::Scroll { dx, dy });
            v.step(t + ms(1000 + 100 * n as u64), SIZE, seen(s.clone()));
            assert_eq!(v.draw(t).marks.scroll, Some(way), "{n}");
        }
        v.step(t + ms(1000 + 200 + 600), SIZE, seen(after(&s)));
        assert_eq!(v.draw(t).marks.scroll, None, "прокрутка на ноль срока не продлевает");
    }

    /// Журнал скрытой вкладки читается, только когда её показали: старое в нём за новое не выдаётся.
    #[test]
    fn a_tab_shown_again_does_not_replay_old_actions() {
        let t = Instant::now();
        let mut s = acts(1, &[text("давно"), ActionKind::Navigate("https://h.test/".into()), ActionKind::Scroll { dx: 0.0, dy: 9.0 }]);
        s.actions.iter_mut().for_each(|a| a.at -= Duration::from_secs(5));
        let mut v = ready(t);
        let other = || Some(Seen { id: 2, index: 2, count: 2, ..seen(state(1)).unwrap() });
        v.step(t + ms(500), SIZE, other());
        v.step(t + ms(1000), SIZE, seen(s.clone()));
        assert_eq!(v.draw(t).marks, Marks::default());
        v.step(t + ms(1100), SIZE, other());
        // Продолжено, пока вкладку не показывали, — когда, неизвестно; на глазах — сейчас.
        (s.seq, s.actions[0].seq) = (4, 4);
        s.actions.truncate(1);
        v.step(t + ms(60_000), SIZE, seen(s.clone()));
        assert_eq!(v.draw(t).marks.typed, "");
        (s.seq, s.actions[0].seq) = (5, 5);
        v.step(t + ms(60_100), SIZE, seen(s));
        assert_eq!(v.draw(t).marks.typed, "«давно»");
        // Отметки — только показываемой вкладки.
        v.step(t + ms(60_200), SIZE, other());
        assert_eq!(v.draw(t).marks, Marks::default());
    }

    #[test]
    fn loading_shows_the_address_and_the_requests() {
        let t = Instant::now();
        let mut v = ready(t);
        let mut s = WatchState { loading: true, in_flight: 3, url: "https://user:S3kr@h.test/p?token=S3kr#S3kr".into(), ..state(1) };
        let mut status = |n: u64, s: &WatchState| {
            let step = v.step(t + ms(1000 + 100 * n), SIZE, seen(s.clone()));
            (step.ask, step.draw, v.draw(t).marks.status.to_string())
        };
        assert_eq!(status(0, &s), (None, true, "загрузка, запросов: 3 — https://h.test/p?token=…#…".into()));
        assert!(!status(1, &s).1);
        s.in_flight = 0;
        assert_eq!(status(2, &s), (None, true, "загрузка — https://h.test/p?token=…#…".into()));
        s.loading = false;
        assert_eq!(status(3, &s), (None, true, String::new()));
        // Переход, о котором страница ещё не знает; секреты адреса и здесь не видны.
        let go = acts(1, &[ActionKind::Navigate("https://h.test/?S3kr".into()), text("https://h.test/?a=S3kr")]);
        assert_eq!(status(4, &go).2, "переход — https://h.test/?…");
        assert_eq!(v.draw(t).marks.typed, "«https://h.test/?a=…»");
    }

    #[test]
    fn the_transition_mark_ends_with_the_loading() {
        let t = Instant::now();
        let mut v = ready(t);
        let s = WatchState { loading: true, url: "https://h.test/a".into(), ..acts(1, &[ActionKind::Navigate("https://h.test/a".into())]) };
        v.step(t + ms(1000), SIZE, seen(s.clone()));
        assert_eq!(v.draw(t).marks.status, "загрузка — https://h.test/a");
        assert!(v.step(t + ms(1300), SIZE, seen(WatchState { loading: false, ..after(&s) })).draw);
        assert_eq!(v.draw(t).marks.status, "", "страница загружена, перехода больше нет");
    }

    /// Между чтениями журнала прошло дольше любого срока отметки: зритель считал кадр.
    #[test]
    fn a_long_raster_does_not_drop_the_typing() {
        let t = Instant::now();
        let mut v = ready(t);
        let mut s = acts(1, &[text("ко")]);
        v.step(t + ms(1000), SIZE, seen(s.clone()));
        (s.seq, s.actions[0].seq, s.actions[0].kind) = (2, 2, text("кот"));
        s.actions[0].at -= Duration::from_secs(5);
        v.step(t + ms(6000), SIZE, seen(s.clone()));
        assert_eq!(v.draw(t).marks.typed, "«кот»", "продолжение");
        let mut s = acts(3, &[ActionKind::Key("Enter".into())]);
        s.actions[0].at -= Duration::from_secs(4);
        v.step(t + ms(12_000), SIZE, seen(s));
        assert_eq!(v.draw(t).marks.typed, "[Enter]", "новое действие");
    }

    /// Журнал, как его пишет страница: набор подряд — одно действие, клавиша его прерывает.
    struct Journal {
        t: Instant,
        n: u64,
        v: View,
        open: Option<(u64, String)>,
        painter: untra_gfx::show::Painter,
    }

    impl Journal {
        fn new() -> Journal {
            let t = Instant::now();
            Journal { t, n: 0, v: ready(t), open: None, painter: untra_gfx::show::Painter::new() }
        }

        fn read(&mut self, id: u64, kind: ActionKind) -> String {
            let action = ActionMark { seq: self.n, id, at: SystemTime::now(), kind };
            self.look(WatchState { seq: self.n, actions: vec![action], ..state(1) })
        }

        fn look(&mut self, s: WatchState) -> String {
            self.v.step(self.t + ms(1000 + self.n * 40), SIZE, seen(s));
            self.v.draw(self.t).marks.typed.to_string()
        }

        fn typed(&mut self, more: &str) -> String {
            self.n += 1;
            let (id, whole) = self.open.take().map_or((self.n, more.to_string()), |(id, had)| (id, had + more));
            self.open = Some((id, whole.clone()));
            self.read(id, text(&whole))
        }

        fn act(&mut self, kind: ActionKind) -> String {
            self.n += 1;
            self.open = None;
            self.read(self.n, kind)
        }

        fn key(&mut self, name: &str) -> String {
            self.act(ActionKind::Key(name.into()))
        }

        fn click(&mut self) -> String {
            self.act(ActionKind::Click { x: 1.0, y: 1.0, button: MouseButton::Left })
        }

        /// Картинка окна — она же уходит в `UNTRA_SHOW_DUMP`.
        fn picture(&mut self) -> RawFrame {
            self.painter.compose(&self.v.draw(self.t).scene(), 400, 80)
        }
    }

    /// Все плашки и картинки за время набора `pattern`: `{}` — секрет, `⌫`, `←`, `⏎` — клавиши, `☝` — щелчок.
    fn typing(pattern: &str, secret: &str, by_key: bool) -> Vec<(String, RawFrame)> {
        let mut j = Journal::new();
        let mut out = Vec::new();
        let mut enter = |j: &mut Journal, piece: &str| {
            let shown = j.typed(piece);
            out.push((shown, j.picture()));
        };
        for (n, part) in pattern.split("{}").enumerate() {
            let secret = if n > 0 { secret } else { "" };
            for part in [secret, part] {
                for piece in part.split_inclusive(['⌫', '←', '⏎', '☝']) {
                    let text = piece.trim_end_matches(['⌫', '←', '⏎', '☝']);
                    match by_key {
                        true => text.chars().for_each(|c| enter(&mut j, c.encode_utf8(&mut [0; 4]))),
                        false if !text.is_empty() => enter(&mut j, text),
                        false => {}
                    }
                    match piece.chars().last() {
                        Some('⌫') => drop(j.key("Backspace")),
                        Some('←') => drop(j.key("ArrowLeft")),
                        Some('⏎') => drop(j.key("Enter")),
                        Some('☝') => drop(j.click()),
                        _ => {}
                    }
                }
            }
        }
        out
    }

    /// На каждом шаге набора окно и дамп одни и те же, каким бы ни был секрет.
    #[test]
    fn a_secret_typed_in_an_address_is_never_shown() {
        for (pattern, last) in [
            ("https://{}@h.test/", "«https://h.test/»"),
            ("https://{}", "«https://…»"),
            ("https:///{}@h.test/", "«https://h.test/»"),
            ("https://user:{}@h.test/p", "«https://h.test/p»"),
            ("https://user:p@{}@h.test/p", "«https://h.test/p»"),
            ("(https://user:{}@h.test/p", "«(https://h.test/p»"),
            ("user:{}@h.test", "«…»"),
            ("user:{}@h.test/", "«…@h.test/»"),
            ("user:p@{}@h.test/", "«…@h.test/»"),
            ("//{}@h.test/", "«…@h.test/»"),
            ("вход user:{}@h.test да", "«вход …@h.test да»"),
            ("https://h.test/?token={}", "«https://h.test/?token=…»"),
            ("https://h.test/?{}", "«https://h.test/?…»"),
            ("https://h.test/#{}", "«https://h.test/#…»"),
            ("h.test/?{}", "«h.test/?…»"),
            ("h.test/?{}:1", "«h.test/?…»"),
            ("https://h.test/r/https://user:{}@x.test/", "«https://h.test/r/https://…»"),
            ("data:text/html,{}", "«data:»"),
            // Набор прерван: остаток значения остаётся скрытым.
            ("https://h.test/?token={}⌫{}", "«https://h.test/?token=…» [Backspace] «…»"),
            ("https://user:{}⌫{}@h.test/", "«https://…» [Backspace] «…»"),
            ("https://{}⌫{}@h.test/", "«https://…» [Backspace] «…»"),
            ("https:/⌫//{}@h.test/", "«https:…» [Backspace] «…»"),
            ("user:{}⌫{}@h.test", "«user:…» [Backspace] «…»"),
            ("user⌫:{}@h.test/", "«user» [Backspace] «…»"),
            ("h.test/ ⌫?{}", "«h.test/» [Backspace] «…»"),
            ("h.test/ кот⌫?{}", "«h.test/ кот» [Backspace] «…»"),
            ("h.test/?a={}←{}", "«h.test/?a=…» [ArrowLeft] «…»"),
            ("h.test/?a={} ⌫{}", "«h.test/?a=…» [Backspace] «…»"),
            ("h.test/?a={}⏎{}", "«h.test/?a=…» [Enter] «…»"),
            ("h.test/?a={}☝{}", "«h.test/?a=…» «…»"),
        ] {
            for by_key in [true, false] {
                let (one, two) = (typing(pattern, "S3kr9", by_key), typing(pattern, "w0rd7", by_key));
                let plates = |all: &[(String, RawFrame)]| all.iter().map(|s| s.0.clone()).collect::<Vec<_>>();
                assert_eq!(plates(&one), plates(&two), "{pattern}, по клавише: {by_key}");
                assert!(one.iter().zip(&two).all(|(a, b)| a.1 == b.1), "{pattern}, по клавише: {by_key}: картинки разные");
                assert_eq!(one.last().unwrap().0, last, "{pattern}, по клавише: {by_key}");
            }
        }
        // Видимый набор картинку меняет: равенство выше не от пустых картинок.
        assert_ne!(typing("{}", "S3kr9", false)[0].1, typing("{}", "w0rd7", false)[0].1);
    }

    #[test]
    fn ordinary_typing_stays_visible() {
        for by_key in [true, false] {
            // Видно всё и на каждом шаге.
            for line in ["кот и пёс", "C# или C++?", "почему?да", "почта bob@h.test", "цена 5.99 / 3 шт."] {
                let shown = typing(line, "", by_key);
                assert!(shown.iter().all(|s| !s.0.contains('…')), "{line}");
                assert_eq!(shown.last().unwrap().0, format!("«{line}»"));
            }
            for (pattern, last) in [
                ("погода в 12:30 завтра", "«погода в 12:30 завтра»"),
                ("site:h.test кот", "«site:h.test кот»"),
                ("https://h.test/path", "«https://h.test/path»"),
                ("http://h.test:8080/ кот", "«http://h.test:8080/ кот»"),
                ("кот⌫т и пёс", "«кот» [Backspace] «т и пёс»"),
                ("https://h.test/pa⌫ath", "«https://h.test/pa» [Backspace] «ath»"),
                ("https://h.test☝Москва", "«https://…» «Москва»"),
                ("https://h.test/?a=1⏎кот и пёс", "«https://h.test/?a=…» [Enter] «… и пёс»"),
            ] {
                assert_eq!(typing(pattern, "", by_key).last().unwrap().0, last, "{pattern}");
            }
        }
    }

    #[test]
    fn a_finished_or_replaced_line_hides_no_more() {
        // Enter и Tab оканчивают слово.
        let mut j = Journal::new();
        assert_eq!(j.typed("https://h.test"), "«https://…»");
        assert_eq!(j.key("Enter"), "«https://h.test/» [Enter]");
        let mut j = Journal::new();
        assert_eq!(j.typed("site:h.test"), "«site:…»");
        assert_eq!(j.key("Tab"), "«site:h.test» [Tab]");
        // Другое поле, стёртая строка, новый документ.
        const SECRET: &str = "https://h.test/?a=S3kr";
        let mut j = Journal::new();
        j.typed(SECRET);
        j.key("Tab");
        assert!(j.typed("Москва").ends_with("[Tab] «Москва»"));
        let mut j = Journal::new();
        j.typed(SECRET);
        j.key("Control+a");
        j.key("Backspace");
        assert!(j.typed("Москва").ends_with("[Backspace] «Москва»"));
        let page = |url: &str, loading| WatchState { url: url.into(), loading, ..state(1) };
        for (url, last) in [("https://b.test/", "«Москва»"), ("https://a.test/#x", "«…»")] {
            let mut j = Journal::new();
            j.look(page("https://a.test/", false));
            j.n += 1;
            let action = ActionMark { seq: j.n, id: j.n, at: SystemTime::now(), kind: text(SECRET) };
            j.look(WatchState { seq: j.n, actions: vec![action], ..page("https://a.test/", false) });
            j.key("Enter");
            j.look(page(url, true));
            j.look(page(url, false));
            assert!(j.typed("Москва").ends_with(last), "{url}");
        }
        // Часть журнала пропала: что набрано до этого, неизвестно.
        let mut j = Journal::new();
        j.n = 40;
        let many: Vec<ActionKind> = (0..JOURNAL).map(|_| ActionKind::Key("Backspace".into())).collect();
        j.look(acts(9, &many));
        assert!(j.typed("S3kr кот").ends_with("«… кот»"));
    }

    #[test]
    fn a_held_button_is_shown_until_it_is_released() {
        let t = Instant::now();
        let mut v = ready(t);
        let mut n = 0;
        let mut held = |marks: &[(PointerKind, u16)]| {
            n += 1;
            let at = t + ms(1000 + 100 * n);
            let pointer = marks.iter().map(|&(kind, buttons)| PointerMark { buttons, ..mark(at, kind) }).collect();
            v.step(at, SIZE, seen(WatchState { pointer, ..state(1) }));
            v.draw(at).marks.held.map(|h| h.button)
        };
        let (down, up) = (PointerKind::Down, PointerKind::Up);
        let (left, right) = (MouseButton::Left, MouseButton::Right);
        assert_eq!(held(&[(down(left), 1)]), Some(RingButton::Left));
        assert_eq!(held(&[(PointerKind::Move, 1)]), Some(RingButton::Left));
        assert_eq!(held(&[(up(right), 1)]), Some(RingButton::Left), "отпущена другая");
        assert_eq!(held(&[(up(left), 0)]), None);
        assert_eq!(held(&[(down(right), 2), (up(right), 0)]), None, "щелчок между чтениями журнала");
        // Отпускания в журнале нет: мышь идёт уже без кнопок.
        assert_eq!(held(&[(down(right), 2)]), Some(RingButton::Right));
        assert_eq!(held(&[(PointerKind::Move, 0)]), None);
    }

    /// Настоящая страница: по окну не узнать ни пароля, ни его длины, а обычное поле видно.
    #[test]
    fn a_password_never_reaches_the_window() {
        use untra_page::{KeyAction, KeyInput, LoadOptions, Page, Watch};
        let typed = |field: &str, text: &str| {
            let profile = untra_profile::load(include_str!("../../../profile/examples/windows-x64-cft157-ref.json")).expect("пример профиля");
            let watch = Watch::new();
            let opts = LoadOptions { virtual_time: true, profile: Some(std::sync::Arc::new(profile)), watch: Some(watch.clone()), ..LoadOptions::DEFAULT };
            let html = "<!DOCTYPE html><input id=user><input id=pass type=password><input id=eye type=password>";
            let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
            p.evaluate(&format!("{field}.focus()")).expect("фокус");
            // Часы зрителя стоят: сроки отметок от скорости машины не зависят.
            let (t, mut v) = (Instant::now(), View::new());
            let mut shown = Vec::new();
            let mut look = |v: &mut View| {
                v.step(t, SIZE, seen(watch.state(v.since(1))));
                let d = v.draw(t);
                shown.push((d.marks.status.to_string(), d.marks.typed.to_string(), v.title()));
            };
            for c in text.chars() {
                let down = KeyInput { action: KeyAction::KeyDown, key: c.into(), code: String::new(), key_code: 0, text: c.into(), location: 0, repeat: false, modifiers: 0, commands: Vec::new() };
                p.dispatch_key(&down);
                p.dispatch_key(&KeyInput { action: KeyAction::KeyUp, text: String::new(), ..down });
                look(&mut v);
            }
            // «Показать пароль» после набора и вставка целиком.
            p.evaluate("eye.type = 'text'").expect("тип");
            p.insert_text(text);
            look(&mut v);
            shown.dedup();
            shown
        };
        for field in ["pass", "eye"] {
            let shown = typed(field, "S3kr");
            assert_eq!(shown, typed(field, "другой пароль"), "{field}");
            assert!(shown.iter().all(|s| s.1 == MASK), "{field}: {shown:?}");
        }
        assert_eq!(typed("user", "ab").last().expect("набор").1, "«abab»");
    }
}
