//! Наблюдение за страницей для окна `--show`: страница пишет сюда ввод, который сама получила, и
//! отдаёт кадры по просьбе; зритель читает со своего потока и заданий странице не ставит.
//! Без наблюдателя ([`crate::LoadOptions::watch`] — `None`) страница ничего не пишет.

use crate::MouseButton;
use crate::netlog::{self, SharedLog};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};
use untra_bindings::NodeMethods;
use untra_dom::{CaptureLayout, FrameShots, KeyAction, KeyInput, MOD_ALT, MOD_CTRL, MOD_META, MOD_SHIFT, Node, TypingTarget, Window};
use untra_js::{Gc, Root, Scope};
use untra_url::without_userinfo;

/// Точек пути мыши в кольце.
const POINTER_MARKS: usize = 256;
/// Действий в кольце.
const ACTION_MARKS: usize = 32;
/// Знаков текста в одном действии; дальше — «…».
const TEXT_MAX: usize = 200;
/// Съём не начинается, если работа страницы с известным сроком ближе его ожидаемой цены:
/// медианы последних `COSTS`, а пока их меньше `FIRST_COSTS` — `FIRST_COST`.
const COSTS: usize = 8;
const FIRST_COSTS: usize = 3;
const FIRST_COST: Duration = Duration::from_millis(8);
/// Не больше одного съёма на столько его цен: съём идёт на потоке страницы.
const REST: u32 = 50;
/// Кадр с неготовым вложенным кадром без смены картинки повторяется не чаще этого и [`REST`], даже
/// когда страница тиха; повторяет хозяин её потока ([`Watch::crowded`]).
const PARTIAL_REST: Duration = Duration::from_millis(100);
/// Вместо ввода в поле пароля и ввода, цель которого не определена; длина не выдаётся.
pub const MASK: &str = "•••";

/// Журнал наблюдения вкладки: переживает навигации (один `Arc` на все её страницы).
#[derive(Default)]
pub struct Watch(Mutex<Inner>);

#[derive(Default)]
struct Inner {
    seq: u64,
    pointer: VecDeque<PointerMark>,
    actions: VecDeque<ActionMark>,
    /// Последнее действие продолжается следующим таким же (набор, прокрутка).
    open: Option<Open>,
    cursor: Option<(f32, f32)>,
    generation: u64,
    /// Версия входов картинки, которой отвечает `generation`; `None` — документ новый.
    picture: Option<u64>,
    in_flight: usize,
    title: String,
    url: String,
    loading: bool,
    viewport: (f32, f32),
    /// Просьба зрителя: наибольшая ширина и высота.
    wanted: Option<(u32, u32)>,
    frame: Option<WatchFrame>,
    /// Картинка последнего снятого кадра и предел, с которым он снят.
    shot: Option<(u64, (u32, u32))>,
    /// Просьбе отказано из-за отдыха после съёма: до этого срока.
    resting: Option<Instant>,
    crowded: Option<Crowded>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Open {
    Text,
    Secret,
    Scroll,
}

/// Состояние для зрителя ([`Watch::state`]).
#[derive(Clone, Debug, Default)]
pub struct WatchState {
    /// Номер последней записи: передаётся следующему [`Watch::state`].
    pub seq: u64,
    /// Точки, полученные страницей, старшие первыми.
    pub pointer: Vec<PointerMark>,
    /// Действия, старшие первыми. Продолженное действие приходит ещё раз с тем же `id`.
    pub actions: Vec<ActionMark>,
    /// Последняя точка мыши, CSS px окна просмотра.
    pub cursor: Option<(f32, f32)>,
    /// Растёт, когда могла смениться картинка страницы.
    pub generation: u64,
    /// Запросов без ответа.
    pub in_flight: usize,
    pub title: String,
    pub url: String,
    pub loading: bool,
    /// Окно просмотра, CSS px.
    pub viewport: (f32, f32),
    /// Просьбе кадра отказано до этого срока: страница отдыхает от прошлого съёма.
    pub resting: Option<Instant>,
}

/// Точка мыши, CSS px окна просмотра.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointerMark {
    pub seq: u64,
    pub at: Instant,
    pub x: f32,
    pub y: f32,
    /// Нажатые кнопки (биты [`MouseButton::bit`]).
    pub buttons: u16,
    pub kind: PointerKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerKind {
    Move,
    Down(MouseButton),
    Up(MouseButton),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ActionMark {
    pub seq: u64,
    /// Номер действия: у продолженного (набор по букве, прокрутка) прежний, `seq` новый.
    pub id: u64,
    pub at: SystemTime,
    pub kind: ActionKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ActionKind {
    Navigate(String),
    Click { x: f32, y: f32, button: MouseButton },
    /// Набранный текст; ввод в поле пароля — [`MASK`].
    Text(String),
    /// Служебная клавиша, с сочетанием: `Enter`, `Control+a`.
    Key(String),
    Scroll { dx: f32, dy: f32 },
}

/// Кадр страницы ([`Watch::take_frame`]).
#[derive(Clone, Debug)]
pub struct WatchFrame {
    /// Запись кадра: пиксели считает зритель.
    pub image: untra_gfx::show::Recorded,
    pub generation: u64,
    /// Предел размера из просьбы.
    pub max: (u32, u32),
    /// Время съёма на потоке страницы.
    pub cost: Duration,
}

impl std::fmt::Debug for Watch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Watch").finish_non_exhaustive()
    }
}

/// Чего ждёт просьба кадра ([`Watch::crowded`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Crowded {
    /// Цена съёма: ближе неё работы страницы быть не должно.
    pub cost: Duration,
    /// Конец отдыха после неполного съёма: вложенный кадр не готов или кадра нет вовсе — не сошлись части отрисовки
    /// ([`FrameShots::partial`]). Причина уходит и без смены картинки.
    pub rest: Option<Instant>,
    /// Не отказ, а сам такой съём: повтор нужен, только если страница с тех пор работала.
    pub shot: bool,
}

impl Watch {
    pub fn new() -> Arc<Watch> {
        Arc::default()
    }

    /// Записи после `since` ([`WatchState::seq`] прошлого вызова; 0 — все в кольцах) и текущее состояние.
    pub fn state(&self, since: u64) -> WatchState {
        let s = self.lock();
        WatchState {
            seq: s.seq,
            pointer: s.pointer.iter().filter(|m| m.seq > since).copied().collect(),
            actions: s.actions.iter().filter(|m| m.seq > since).cloned().collect(),
            cursor: s.cursor,
            generation: s.generation,
            in_flight: s.in_flight,
            title: s.title.clone(),
            url: s.url.clone(),
            loading: s.loading,
            viewport: s.viewport,
            resting: s.resting,
        }
    }

    /// Просьба кадра не больше `max_w`×`max_h`; заменяет прежнюю. Страница ответит, когда картинка
    /// отлична от последнего снятого кадра.
    pub fn request_frame(&self, max_w: u32, max_h: u32) {
        self.lock().wanted = Some((max_w, max_h));
    }

    /// Просьба ждёт, а окно об этом не знает и само повторит недолго: хозяин потока страницы возвращается к
    /// [`crate::Page::serve_watch`] без него, когда съёму ничто не мешает.
    pub fn crowded(&self) -> Option<Crowded> {
        self.lock().crowded
    }

    /// Готовый кадр; отдаётся один раз.
    pub fn take_frame(&self) -> Option<WatchFrame> {
        self.lock().frame.take()
    }

    /// Вкладку не показывают: готовый кадр отпущен, к отказанной просьбе не возвращаются.
    pub fn hide(&self) {
        let mut s = self.lock();
        (s.frame, s.crowded) = (None, None);
    }

    /// Действие, которого страница не видит (переход до ответа).
    pub fn note(&self, kind: ActionKind) {
        let kind = match kind {
            ActionKind::Navigate(url) => ActionKind::Navigate(without_userinfo(&url).into_owned()),
            kind => kind,
        };
        let mut s = self.lock();
        s.open = None;
        s.act(kind);
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn pointer(&self, x: f64, y: f64, buttons: u16, kind: PointerKind) {
        let mut s = self.lock();
        let (x, y) = (x as f32, y as f32);
        s.seq += 1;
        let mark = PointerMark { seq: s.seq, at: Instant::now(), x, y, buttons, kind };
        push(&mut s.pointer, POINTER_MARKS, mark);
        s.cursor = Some((x, y));
        if let PointerKind::Down(button) = kind {
            s.open = None;
            s.act(ActionKind::Click { x, y, button });
        }
    }

    pub(crate) fn scroll(&self, dx: f64, dy: f64) {
        let (dx, dy) = (dx as f32, dy as f32);
        self.lock().extend(Open::Scroll, ActionKind::Scroll { dx, dy }, |kind| {
            if let ActionKind::Scroll { dx: x, dy: y } = kind {
                *x += dx;
                *y += dy;
            }
        });
    }

    /// Начата навигация к `url`.
    pub(crate) fn navigating(&self, url: &str) {
        let mut s = self.lock();
        s.url = without_userinfo(url).into_owned();
        s.loading = true;
    }

    /// Навигация не удалась: нового документа не будет.
    pub(crate) fn navigation_failed(&self) {
        self.lock().loading = false;
    }

    /// Набор `text`; `secret` — цель пароль или не определена.
    pub(crate) fn text(&self, text: &str, secret: bool) {
        if text.is_empty() {
            return;
        }
        if secret {
            self.lock().extend(Open::Secret, ActionKind::Text(MASK.into()), |_| {});
            return;
        }
        self.lock().extend(Open::Text, ActionKind::Text(clipped("", text)), |kind| {
            if let ActionKind::Text(t) = kind {
                *t = clipped(t, text);
            }
        });
    }

    pub(crate) fn key(&self, name: String, secret: bool) {
        if secret {
            return self.text(MASK, true);
        }
        self.note(ActionKind::Key(name));
    }
}

/// `head` с добавленным `tail`, не длиннее [`TEXT_MAX`] знаков.
fn clipped(head: &str, tail: &str) -> String {
    let used = head.chars().count();
    if used > TEXT_MAX {
        return head.into();
    }
    let mut out = String::from(head);
    let mut rest = tail.chars();
    out.extend(rest.by_ref().take(TEXT_MAX - used));
    if rest.next().is_some() {
        out.push('…');
    }
    out
}

fn push<T>(ring: &mut VecDeque<T>, max: usize, item: T) {
    if ring.len() == max {
        ring.pop_front();
    }
    ring.push_back(item);
}

impl Inner {
    fn act(&mut self, kind: ActionKind) {
        self.seq += 1;
        let mark = ActionMark { seq: self.seq, id: self.seq, at: SystemTime::now(), kind };
        push(&mut self.actions, ACTION_MARKS, mark);
    }

    /// Продолжает последнее действие, если оно того же рода `open`, иначе начинает новое.
    fn extend(&mut self, open: Open, first: ActionKind, more: impl FnOnce(&mut ActionKind)) {
        if self.open != Some(open) {
            self.open = Some(open);
            return self.act(first);
        }
        // Новый номер выдал бы число нажатий, то есть длину.
        if open == Open::Secret {
            return;
        }
        self.seq += 1;
        if let Some(last) = self.actions.back_mut() {
            last.seq = self.seq;
            more(&mut last.kind);
        }
    }
}

thread_local! {
    /// Наблюдение страницы потока (на потоке одна страница): тело кадра страницы не знает.
    static CURRENT: RefCell<Option<Rc<Attached>>> = const { RefCell::new(None) };
}

/// Наблюдение, подключённое к странице.
pub(crate) struct Attached {
    watch: Arc<Watch>,
    net: SharedLog,
    /// Поля, набор в которые уже был секретом: «показать пароль» меняет `type`, а не содержимое.
    secrets: RefCell<Vec<Root<Node>>>,
    /// Съём упал: до следующей страницы кадров нет.
    broken: Cell<bool>,
    /// Последние записи вложенных кадров.
    frames: FrameShots,
    costs: RefCell<Costs>,
    /// Начало последнего съёма и отдых после него ([`REST`]).
    rest: Cell<Option<(Instant, Duration)>>,
    /// Цена каждого съёма вместо измеренной.
    #[cfg(feature = "testing")]
    price: Cell<Option<Duration>>,
}

/// Цель набора в один момент события ввода.
#[derive(Clone, Copy)]
pub(crate) struct Target {
    secret: bool,
    known: bool,
    moves: u64,
}

/// Держит наблюдение страницы: с ней и снимается.
pub(crate) struct Guard(Rc<Attached>);

impl Drop for Guard {
    fn drop(&mut self) {
        // Страница следующей навигации могла подключиться раньше, чем снята эта.
        let _ = CURRENT.try_with(|c| {
            let mut c = c.borrow_mut();
            if c.as_ref().is_some_and(|a| Rc::ptr_eq(a, &self.0)) {
                *c = None;
                untra_dom::set_viewer(false);
            }
        });
    }
}

impl Guard {
    pub(crate) fn attached(&self) -> Rc<Attached> {
        self.0.clone()
    }
}

impl std::ops::Deref for Guard {
    type Target = Attached;
    fn deref(&self) -> &Attached {
        &self.0
    }
}

/// Подключает `watch` к строящейся странице потока.
pub(crate) fn attach(watch: Option<Arc<Watch>>, net: &SharedLog) -> Option<Guard> {
    let at = watch.map(|watch| {
        {
            let mut s = watch.lock();
            (s.picture, s.resting, s.crowded) = (None, None, None);
        }
        Rc::new(Attached { watch, net: net.clone(), secrets: RefCell::default(), broken: Cell::new(false), frames: FrameShots::default(), costs: RefCell::default(), rest: Cell::default(), #[cfg(feature = "testing")] price: Cell::default() })
    });
    CURRENT.with(|c| c.borrow_mut().clone_from(&at));
    untra_dom::set_viewer(at.is_some());
    at.map(Guard)
}

/// Конец кадра страницы.
pub(crate) fn frame_done<'s>(cx: &mut Scope<'s, '_>, top: Gc<'s, Window>) {
    let Some(at) = CURRENT.with(|c| c.borrow().clone()) else { return };
    let network = netlog::lock(&at.net).idle.due(Instant::now());
    let due = [untra_js::event_loop::known_work(cx), network].into_iter().flatten().min();
    at.serve(cx, top, due, false);
}

impl Attached {
    pub(crate) fn watch(&self) -> &Watch {
        &self.watch
    }

    /// Обновляет состояние для зрителя; возврат — предел просимого кадра, если картинка отлична от
    /// последнего снятого.
    pub(crate) fn refresh<'s>(&self, cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Option<(u32, u32)> {
        let picture = untra_dom::picture_version(cx, w);
        let loading = untra_dom::document_loading(cx, w);
        let url = w.url(cx);
        let url = without_userinfo(url.as_str());
        let viewport = untra_dom::viewport_size(cx, w);
        let in_flight = netlog::lock(&self.net).pending();
        let changed = self.watch.lock().picture != Some(picture);
        // Заголовок — узел документа: без правок дерева он прежний.
        let title = changed.then(|| {
            let d = w.document(cx);
            untra_dom::document_title(cx, d)
        });
        if changed {
            self.frames.prune(cx, w);
        }
        let mut s = self.watch.lock();
        if changed {
            s.picture = Some(picture);
            s.generation += 1;
        }
        if let Some(t) = title {
            s.title = t;
        }
        if s.url != *url {
            s.url = url.into_owned();
        }
        s.loading = loading;
        s.in_flight = in_flight;
        if let Some((vw, vh)) = viewport {
            s.viewport = (vw as f32, vh as f32);
        }
        s.wanted.filter(|&max| s.shot != Some((s.generation, max)))
    }

    /// Прежних съёмов будто не было: ни отдыха, ни цен.
    #[cfg(feature = "testing")]
    pub(crate) fn forget_costs(&self) {
        self.rest.set(None);
        self.costs.take();
    }

    /// Прежние съёмы стоили `cost`, столько же стоят следующие; отдых после прежнего идёт.
    #[cfg(feature = "testing")]
    pub(crate) fn expect_cost(&self, cost: Duration) {
        self.price.set(Some(cost));
        self.costs.take();
        (0..FIRST_COSTS).for_each(|_| self.costs.borrow_mut().add(cost));
    }

    /// Есть ли запросы без ответа.
    pub(crate) fn loading(&self) -> bool {
        netlog::lock(&self.net).pending() > 0
    }

    /// Состояние и, если зритель просил и картинка сменилась, кадр — только с раскладки, которую
    /// страница посчитала сама. `due` — срок ближайшей работы страницы; `quiet` — её нет и ждать
    /// нечего: ни ответов сети, ни воркеров, ни `WebSocket`. Отказ оставляет просьбу до следующего раза.
    pub(crate) fn serve<'s>(&self, cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, due: Option<Duration>, quiet: bool) {
        let asked = self.refresh(cx, w).filter(|_| !self.broken.get());
        // Отказ помнится до следующего взгляда на просьбу.
        self.watch.lock().crowded = None;
        let Some(max) = asked else { return };
        let started = now();
        // Та же неполная картинка: ждать есть чего и на тихой странице.
        let partial = self.frames.partial();
        let least = if partial { PARTIAL_REST } else { Duration::ZERO };
        let resting = self.rest.get().map(|(at, rest)| at + rest.max(least)).filter(|&t| started < t && (partial || !quiet));
        // Сроком отдыха окно обнуляет счёт просьб, а неполная картинка может не дождаться годной никогда.
        self.watch.lock().resting = resting.filter(|_| !partial);
        let wait = |rest, shot| self.watch.lock().crowded = Some(Crowded { cost: self.costs.borrow().expected(), rest, shot });
        if resting.is_some() {
            if partial {
                wait(resting, false);
            }
            return;
        }
        if !self.costs.borrow().fit(due) {
            wait(None, false);
            return;
        }
        {
            // До съёма: неснятая картинка повторно не снимается, просьба ждёт следующей.
            let mut s = self.watch.lock();
            s.shot = Some((s.generation, max));
        }
        // Паника съёма — неснятый кадр: ни странице (`error` окна), ни её потоку она не видна.
        let shoot = || untra_dom::capture_frame(cx, w, max.0, max.1, CaptureLayout::Ready, &self.frames);
        let image = catch_unwind(AssertUnwindSafe(shoot)).unwrap_or_else(|_| {
            eprintln!("untra: page frame capture panicked: frames of this page are off");
            self.broken.set(true);
            Err(untra_dom::ScreenshotError::NoLayout)
        });
        let cost = now().saturating_duration_since(started);
        #[cfg(feature = "testing")]
        let cost = self.price.get().unwrap_or(cost);
        #[cfg(test)]
        let cost = tests::cost().unwrap_or(cost);
        if matches!(image, Ok(Some(_))) {
            self.costs.borrow_mut().add(cost);
        }
        // Отказ после расчёта частей отрисовки — тоже съём; простая проверка готовности — нет.
        if matches!(image, Ok(Some(_))) || self.frames.partial() {
            self.rest.set(Some((started, cost * REST)));
        }
        if self.frames.partial() {
            wait(Some(started + (cost * REST).max(PARTIAL_REST)), true);
        }
        let mut s = self.watch.lock();
        match image {
            Ok(Some(image)) => {
                if image.partial {
                    // Просьба остаётся: зритель сам эту картинку снова не попросит.
                    s.shot = None;
                } else {
                    s.wanted = s.wanted.filter(|w| *w != max);
                }
                s.frame = Some(WatchFrame { image: image.image, generation: s.generation, max, cost });
            }
            // Годной раскладки нет: снимет кадр страницы или простой после того, как она её посчитает.
            Ok(None) => s.shot = None,
            Err(_) => {}
        }
    }

    /// Поле в фокусе сейчас.
    pub(crate) fn target<'s>(&self, cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Target {
        let t = untra_dom::typing_target(cx, w);
        let mut secret = t.target == TypingTarget::Secret;
        if let Some(el) = t.field {
            let mut seen = self.secrets.borrow_mut();
            let known = seen.iter().any(|r| Gc::ptr_eq(r.get(cx), el));
            if secret && !known {
                // Поля вне документа здесь не удерживаются.
                seen.retain(|r| {
                    let n = r.get(cx);
                    Node::is_connected(n, cx)
                });
                seen.push(Root::new(el));
            }
            secret |= known;
        }
        Target { secret, known: t.field.is_some(), moves: t.moves }
    }

    /// Клавиша дошла до страницы; `before`, `after` — цель набора до события и после него.
    pub(crate) fn typed(&self, input: &KeyInput, before: Target, after: Target) {
        let combo = input.modifiers & (MOD_CTRL | MOD_ALT | MOD_META);
        // AltGr — Ctrl и Alt вместе: набор, а не сочетание.
        let typing = combo == 0 || combo == MOD_CTRL | MOD_ALT;
        // Текст вставляют только эти события; `text` прочих клиент мог прислать лишним.
        let inserts = matches!(input.action, KeyAction::KeyDown | KeyAction::Char);
        if typing && inserts && !input.text.is_empty() && !input.text.chars().any(char::is_control) {
            return self.inserted(&input.text, before, after);
        }
        let named = input.key.chars().nth(1).is_some();
        let down = matches!(input.action, KeyAction::RawKeyDown | KeyAction::KeyDown);
        let modifier = matches!(&*input.key, "Shift" | "Control" | "Alt" | "Meta" | "AltGraph" | "CapsLock" | "Dead" | "Process");
        // Буква без текста — `rawKeyDown`: её текст принесёт `char`.
        if !down || input.repeat || input.key.is_empty() || modifier || (typing && !named) {
            return;
        }
        let mut name = String::new();
        for (bit, prefix) in [(MOD_CTRL, "Control+"), (MOD_ALT, "Alt+"), (MOD_META, "Meta+"), (MOD_SHIFT, "Shift+")] {
            if input.modifiers & bit != 0 {
                name.push_str(prefix);
            }
        }
        name.push_str(&input.key);
        // Alt без Ctrl вводит знак на части раскладок: правила набора.
        let secret = if combo == MOD_ALT && !named { hidden(before, after) } else { before.secret };
        self.watch.key(name, secret);
    }

    /// Текст вставлен или набран. Обработчик перевёл фокус — куда попал текст, не известно: секрет.
    pub(crate) fn inserted(&self, text: &str, before: Target, after: Target) {
        self.watch.text(text, hidden(before, after));
    }
}

/// Часы съёма.
fn now() -> Instant {
    #[cfg(test)]
    return tests::clock();
    #[cfg(not(test))]
    Instant::now()
}

/// Цены последних [`COSTS`] съёмов страницы.
#[derive(Default)]
struct Costs(VecDeque<Duration>);

impl Costs {
    fn add(&mut self, cost: Duration) {
        push(&mut self.0, COSTS, cost);
    }

    /// Медиана, а не наибольшая: один скачок машины не останавливает кадры.
    fn expected(&self) -> Duration {
        if self.0.len() < FIRST_COSTS {
            return FIRST_COST;
        }
        let mut costs: Vec<_> = self.0.iter().copied().collect();
        costs.sort_unstable();
        costs[costs.len() / 2]
    }

    /// Успеет ли съём до работы страницы через `due` (`None` — её нет).
    fn fit(&self, due: Option<Duration>) -> bool {
        due.is_none_or(|d| self.expected() < d)
    }
}

/// Набранное за событие показывать нельзя.
fn hidden(before: Target, after: Target) -> bool {
    !before.known || before.secret || after.secret || before.moves != after.moves
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{LoadOptions, Page, RunLimits, RunOutcome};

    thread_local! {
        /// Подставная цена съёма, мс.
        static COST: Cell<Option<u64>> = const { Cell::new(None) };
        /// Попыток съёма.
        static TRIES: Cell<u64> = const { Cell::new(0) };
        /// На сколько часы съёма впереди настоящих, мс.
        static AHEAD: Cell<u64> = const { Cell::new(0) };
        /// Стоящие часы съёма: идут только через [`AHEAD`].
        static HELD: Cell<Option<Instant>> = const { Cell::new(None) };
    }

    pub(super) fn clock() -> Instant {
        HELD.get().unwrap_or_else(Instant::now) + Duration::from_millis(AHEAD.get())
    }

    pub(super) fn cost() -> Option<Duration> {
        TRIES.set(TRIES.get() + 1);
        COST.get().map(Duration::from_millis)
    }

    fn page(html: &str, watch: &Arc<Watch>) -> Page {
        load(html, watch, None, true)
    }

    fn load(html: &str, watch: &Arc<Watch>, loader: Option<Arc<dyn crate::ResourceLoader>>, virtual_time: bool) -> Page {
        let text = include_str!("../../profile/examples/windows-x64-cft157-ref.json");
        let profile = Some(Arc::new(untra_profile::load(text).expect("пример профиля")));
        let opts = LoadOptions { virtual_time, profile, watch: Some(watch.clone()), loader, ..LoadOptions::DEFAULT };
        Page::load_with(html.as_bytes(), opts).expect("загрузка")
    }

    /// Ответы на картинки, пока их не отпустят.
    #[derive(Default)]
    struct Late(std::sync::Mutex<Vec<(crate::Url, crate::Reply)>>);

    impl crate::ResourceLoader for Late {
        fn start(&self, request: crate::Request, reply: crate::Reply) {
            self.0.lock().unwrap().push((request.url, reply));
        }
    }

    fn rested(p: &Page) {
        p.watch.as_ref().expect("зритель").rest.set(None);
    }

    /// Разных картинок и записей журнала страницы, у которой таймер раз в 50 мс правит текст и сам
    /// читает геометрию; `cost` — цена съёма, мс.
    fn pictures(cost: u64) -> (usize, String) {
        let html = "<!DOCTYPE html><div id=d>текст</div><script>n = 0; r = []; t = setInterval(() => { \
                    r.push(performance.now()); d.textContent = 'шаг ' + ++n; d.offsetWidth; if (n == 60) clearInterval(t) }, 50)</script>";
        let watch = Watch::new();
        let mut p = page(html, &watch);
        COST.set(Some(cost));
        let mut seen = std::collections::HashSet::new();
        while p.run_until_idle(RunLimits { max_tasks: 1, max_time: Duration::from_secs(60) }) != RunOutcome::Idle {
            watch.request_frame(640, 480);
            // Без отдыха: съём держит только срок таймера.
            rested(&p);
            if p.evaluate("n > 0 && n < 60").expect("счёт") == "true" {
                p.serve_watch();
                seen.extend(watch.take_frame().map(|f| f.image.raster().expect("растр").bgra));
            }
        }
        COST.set(None);
        (seen.len(), p.evaluate("JSON.stringify(r)").expect("журнал"))
    }

    /// Прежняя страница, снятая позже подключения следующей, зрителя у той не отнимает.
    #[test]
    fn guard_of_the_previous_page_leaves_the_viewer() {
        let net = crate::netlog::NetLog::new(false, None);
        let first = attach(Some(Watch::new()), &net);
        let next = attach(Some(Watch::new()), &net);
        drop(first);
        assert!(untra_dom::has_viewer_for_testing());
        drop(next);
        assert!(!untra_dom::has_viewer_for_testing());
    }

    /// Съём дольше срока таймера узнаётся по первым трём и дальше не начинается.
    #[test]
    fn capture_dearer_than_the_time_left_is_not_taken() {
        let (cheap, log) = pictures(1);
        assert!(cheap >= 5, "разных картинок {cheap}");
        let (dear, same) = pictures(51);
        assert!(dear <= FIRST_COSTS, "разных картинок {dear}");
        assert_eq!(log, same);
    }

    /// Срок тишины сети держит съём и в конце кадра страницы: другой работы у неё уже нет.
    #[test]
    fn frame_end_waits_for_network_quiet() {
        for _ in 0..10 {
            let watch = Watch::new();
            let mut p = page("<!DOCTYPE html><div id=d>текст</div>", &watch);
            for _ in 0..FIRST_COSTS {
                p.watch.as_ref().expect("зритель").costs.borrow_mut().add(Duration::from_secs(1));
            }
            // Первый кадр уносит работу загрузки: у второго остаётся только срок сети.
            p.evaluate("n = 0; f = () => { n++; d.textContent = n; d.offsetWidth }; requestAnimationFrame(f)").expect("кадр");
            p.run_until_idle(RunLimits { max_tasks: 100, max_time: Duration::from_millis(100) });
            watch.request_frame(640, 480);
            p.evaluate("requestAnimationFrame(f)").expect("кадр");
            p.run_until_idle(RunLimits { max_tasks: 100, max_time: Duration::from_millis(100) });
            // Срок — по настоящим часам: истёк за прогон — проверять нечего.
            if p.frames.lifecycle().network_due(Instant::now()).is_none_or(|d| d.is_zero()) {
                continue;
            }
            assert_eq!(p.evaluate("n").expect("счёт"), "2");
            assert!(watch.take_frame().is_none(), "съём перед сроком сети");
            return;
        }
        panic!("срок сети каждый раз истекал раньше кадра");
    }

    /// После съёма — отдых в [`REST`] его цен, если у страницы есть работа; тихой странице ждать нечего.
    #[test]
    fn capture_rests_unless_the_page_is_quiet() {
        for (work, want) in [("setInterval(() => {}, 1e6)", false), ("0", true)] {
            let watch = Watch::new();
            let html = format!("<!DOCTYPE html><div id=d>текст</div><script>{work}</script>");
            let mut p = page(&html, &watch);
            COST.set(Some(1000));
            let mut shot = |text: &str| {
                p.evaluate(&format!("d.textContent = '{text}'; d.offsetWidth")).expect("правка");
                // Тишина сети — тоже срок страницы, по настоящим часам.
                for _ in 0..3 {
                    p.run_until_idle(RunLimits { max_tasks: 3, max_time: Duration::from_secs(1) });
                    std::thread::sleep(Duration::from_millis(300));
                }
                watch.request_frame(640, 480);
                p.serve_watch();
                let left = watch.state(0).resting.map(|t| t.saturating_duration_since(Instant::now()));
                (watch.take_frame().is_some(), left.is_some_and(|l| l > Duration::from_secs(30)))
            };
            let got = (shot("раз"), shot("два"));
            COST.set(None);
            // Отказ говорит зрителю срок отдыха, снятый кадр — нет.
            assert_eq!(got, ((true, false), (want, !want)), "{work}");
        }
    }

    const PIC: &str = "<svg xmlns='http://www.w3.org/2000/svg' width='20' height='20'/>";

    /// Работа страницы до тишины; тишина сети — по настоящим часам.
    fn quiet(p: &mut Page, src: &str) {
        p.evaluate(src).expect("правка");
        let end = Instant::now() + Duration::from_secs(10);
        while p.next_work().is_some() {
            assert!(Instant::now() < end, "{src}: тишины нет");
            p.run_until_idle(RunLimits { max_tasks: 1_000, max_time: Duration::from_millis(50) });
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Картинка, где `::before` и `::after` сменили цвет: части отрисовки отвергнуты
    /// ([`untra_dom::refuse_repaint_for_testing`]), и съёму готовая раскладка не годится, пока страница
    /// не разложит документ заново.
    const MARKS: &str = "<style>#q::before, #q::after { content: \"*\" } #q.a::before, #q.b::after { color: red } #q.a::after, #q.b::before { color: blue }</style><p id=q>текст</p>";

    /// Тихая страница, картинку которой съём собрать не может, — во вложенном кадре или целиком: просьба
    /// зрителя остаётся, но попытка с той же картинкой повторяется после отдыха, а не на каждый взгляд.
    /// Срока такого отдыха зритель не видит. Правка отдыха не ждёт, годная картинка снимается первой же
    /// попыткой, без новой просьбы. Часы съёма стоят: на настоящих отдых прежней картинки мог кончиться,
    /// пока страница доходит до тишины, и правку снимал уже конец её кадра, а не взгляд.
    #[test]
    fn unready_picture_rests_on_a_quiet_page() {
        for (cost, rest) in [(20, 1000), (1, 100)] {
            for framed in [true, false] {
                let watch = Watch::new();
                let (html, doc) = match framed {
                    true => (format!("<!DOCTYPE html><iframe id=f srcdoc='{MARKS}'></iframe>"), "f.contentDocument"),
                    false => (format!("<!DOCTYPE html>{MARKS}"), "document"),
                };
                let mut p = page(&html, &watch);
                let q = format!("{doc}.getElementById('q')");
                quiet(&mut p, "0");
                untra_dom::refuse_repaint_for_testing(true);
                quiet(&mut p, &format!("{q}.className = 'a'"));
                COST.set(Some(cost));
                HELD.set(Some(Instant::now()));
                // Взгляды каждые 10 мс часов съёма в течение `ms`: попыток и картинок; просьба одна.
                let looks = |p: &mut Page, ms: u64| {
                    let tries = TRIES.get();
                    let step = |_: &u64| {
                        AHEAD.set(AHEAD.get() + 10);
                        p.serve_watch();
                        assert_eq!(watch.state(0).resting, None, "{cost}, кадр {framed}: окно просило бы без конца");
                        watch.take_frame().is_some()
                    };
                    let taken = (0..ms / 10).filter(step).count() as u64;
                    (TRIES.get() - tries, taken)
                };
                let part = u64::from(framed);
                let what = format!("{cost}, кадр {framed}");
                watch.request_frame(640, 480);
                assert_eq!(looks(&mut p, 10), (1, part), "{what}: первая попытка");
                let (tries, taken) = looks(&mut p, rest * 5);
                assert!((4..=5).contains(&tries) && taken == tries * part, "{what}: попыток {tries}, картинок {taken} за пять отдыхов");
                // У страницы появилась работа, картинка прежняя.
                p.evaluate("t = setInterval(() => {}, 1e6)").expect("таймер");
                let (tries, taken) = looks(&mut p, rest * 2);
                assert!((1..=2).contains(&tries) && taken == tries * part, "{what}: попыток {tries}, картинок {taken} за два отдыха с работой");
                p.evaluate("clearInterval(t)").expect("таймер");
                quiet(&mut p, &format!("{q}.className = 'b'"));
                assert_eq!(looks(&mut p, 10), (1, part), "{what}: правка");
                quiet(&mut p, &format!("{q}.style.width = '99px'"));
                assert_eq!(looks(&mut p, 10), (1, 1), "{what}: раскладка годна");
                assert_eq!(looks(&mut p, rest * 2), (0, 0), "{what}: просьба исполнена");
                untra_dom::refuse_repaint_for_testing(false);
                COST.set(None);
                HELD.set(None);
                AHEAD.set(0);
            }
        }
    }

    /// Правку держит отдых съёма, затем приходит картинка — в документ или вне его (кадра отрисовки та
    /// не заказывает): правка в окно попадает.
    #[test]
    fn edit_held_by_the_rest_is_shown_after_an_image() {
        const RED: &str = "<body style=\"background: red\"><img id=i>";
        let framed = format!("<iframe id=f srcdoc='{RED}'></iframe>");
        let mut lost = Vec::new();
        for (html, w) in [(RED, "window"), (&framed, "f.contentWindow")] {
            for (image, name) in [("i", "i"), ("(late = new Image)", "late")] {
                let what = format!("{w}, {image}");
                let (watch, late) = (Watch::new(), Arc::new(Late::default()));
                // Виртуальные часы ждут ответа сети, и кадр страницы до него не наступил бы.
                let mut p = load(&format!("<!DOCTYPE html>{html}"), &watch, Some(late.clone()), false);
                let step = RunLimits { max_tasks: 1_000, max_time: Duration::from_millis(50) };
                p.run_until_idle(step);
                p.evaluate(&format!("{w}.eval(`{image}.src = 'https://a.test/late.svg'`)")).expect("картинка");
                p.run_until_idle(step);
                COST.set(Some(20));
                let look = |p: &mut Page, ahead: u64| {
                    AHEAD.set(AHEAD.get() + ahead);
                    watch.request_frame(640, 480);
                    p.serve_watch();
                    watch.take_frame().map(|f| {
                        let r = f.image.raster().expect("растр");
                        r.bgra[(40 * r.width as usize + 40) * 4..][..3].to_vec()
                    })
                };
                let end = Instant::now() + Duration::from_secs(10);
                while look(&mut p, 2000) != Some(vec![0, 0, 255]) {
                    assert!(Instant::now() < end, "{what}: съёма до правки нет");
                    p.run_until_idle(step);
                }
                p.evaluate(&format!("{w}.document.body.style.background = 'lime'; 0")).expect("правка");
                p.run_until_idle(step);
                assert_eq!(look(&mut p, 0), None, "{what}: отдых");
                let (url, reply) = late.0.lock().unwrap().pop().expect("запрос картинки");
                reply.send(Ok(crate::Response {
                    status: 200,
                    headers: vec![("content-type".into(), "image/svg+xml".into())],
                    body: PIC.into(),
                    url,
                    redirects: vec![],
                    status_text: String::new(),
                    tainting: crate::Tainting::Basic,
                    nav: None,
                }));
                quiet(&mut p, "0");
                assert_eq!(p.evaluate(&format!("{w}.eval(`{name}.naturalWidth`)")).expect("ширина"), "20", "{what}");
                if look(&mut p, 2000) != Some(vec![0, 255, 0]) {
                    lost.push(what);
                }
                COST.set(None);
                AHEAD.set(0);
            }
        }
        assert!(lost.is_empty(), "правки в окне нет: {lost:?}");
    }

    /// Окно показа: когда просит кадр (`ask` в `cli/src/show/view.rs`; те же сроки у настоящего окна
    /// проверяет там `an_image_arrived_in_the_rest_is_asked_for_until_it_comes`). Просьб об одной картинке
    /// три, не чаще раза в секунду; отказ из-за отдыха страницы их не тратит.
    #[derive(Default)]
    struct Viewer {
        /// Номер картинки и цвет точки 15,5 последнего кадра.
        shown: Option<(u64, [u8; 3])>,
        asked: Option<Instant>,
        rest: Option<Instant>,
        tries: (u64, u8),
    }

    impl Viewer {
        /// Взгляд окна; `true` — кадр попрошен.
        fn look(&mut self, w: &Watch) -> bool {
            let (now, ms) = (clock(), Duration::from_millis);
            if let Some(f) = w.take_frame() {
                let r = f.image.raster().expect("растр");
                let i = (5 * r.width as usize + 15) * 4;
                self.shown = Some((f.generation, [r.bgra[i], r.bgra[i + 1], r.bgra[i + 2]]));
                self.rest = Some(now + (f.cost * 50).min(ms(2000)));
                self.asked = None;
            }
            let s = w.state(0);
            if self.shown.is_some_and(|f| f.0 == s.generation) {
                return false;
            }
            if s.resting.is_some_and(|t| t > now) {
                self.tries.1 = 0;
                return false;
            }
            if self.asked.is_some_and(|t| now < t + ms(1000)) || self.rest.is_some_and(|t| now < t) {
                return false;
            }
            if self.tries.0 != s.generation {
                self.tries = (s.generation, 0);
            }
            if self.tries.1 == 3 {
                return false;
            }
            self.tries.1 += 1;
            (self.asked, self.rest) = (Some(now), Some(now + ms(100)));
            w.request_frame(4000, 4000);
            true
        }
    }

    /// Картинка `content: url()` пришла, пока съём отдыхает, и больше страница ничего не делает: окно
    /// получает её само, по своим просьбам. Страница с работой отказывает до конца отдыха и называет его
    /// срок; тихой отдых не нужен. Часы съёма стоят, взгляд окна — раз в 100 мс.
    #[test]
    fn image_arrived_in_the_rest_reaches_the_viewer_by_itself() {
        // Съём стоит 100 мс: страница отдыхает 5 с, окно — 2 с, со взгляда, на котором кадр забран.
        for (work, want) in [("setInterval(() => {}, 1e6)", &[2100, 5000][..]), ("0", &[2100][..])] {
            let (watch, late) = (Watch::new(), Arc::new(Late::default()));
            let html = format!("<!DOCTYPE html><style>body{{margin:0;background:white}}.w::before{{content:url(https://a.test/late.svg)}}</style><p id=q style='margin:0'></p><script>{work}</script>");
            let mut p = load(&html, &watch, Some(late.clone()), false);
            let end = Instant::now() + Duration::from_secs(20);
            // Просьбы окна и ответы страницы, для сообщений.
            let log = RefCell::new(Vec::new());
            // Работа страницы до `done`, без взглядов окна.
            let run = |p: &mut Page, what: &str, done: &dyn Fn(&mut Page) -> bool| {
                while !done(p) {
                    assert!(Instant::now() < end, "{work}: {what}; работа через {:?}, просьбы {:?}", p.next_work(), log.borrow());
                    p.run_until_idle(RunLimits { max_tasks: 1_000, max_time: Duration::from_millis(50) });
                    std::thread::sleep(Duration::from_millis(5));
                }
            };
            p.evaluate("q.className = 'w'; 0").expect("правка");
            run(&mut p, "запроса картинки нет", &|_| late.0.lock().unwrap().iter().any(|r| r.0.path() == "/late.svg"));
            COST.set(Some(100));
            HELD.set(Some(Instant::now()));
            let mut viewer = Viewer::default();
            // Страницу будит только просьба; `n` — время часов съёма, мс.
            let mut look = |p: &mut Page, n: u64| {
                AHEAD.set(n);
                let asked = viewer.look(&watch);
                if asked {
                    p.serve_watch();
                    let s = watch.lock();
                    let rest = s.resting.map(|t| t.saturating_duration_since(clock()));
                    log.borrow_mut().push(format!("{n} мс: картинка {}, кадр {}, отдых {rest:?}", s.generation, s.frame.is_some()));
                }
                (asked, viewer.shown)
            };
            assert_eq!(look(&mut p, 0), (true, None), "{work}");
            let (_, before) = look(&mut p, 100);
            let (old, color) = before.unwrap_or_else(|| panic!("{work}: первого кадра нет, просьбы {:?}", log.borrow()));
            assert_eq!(color, [255; 3], "{work}: до ответа");
            let mut replies = late.0.lock().unwrap();
            let at = replies.iter().position(|r| r.0.path() == "/late.svg").expect("запрос картинки");
            let (url, reply) = replies.swap_remove(at);
            drop(replies);
            reply.send(Ok(crate::Response {
                status: 200,
                headers: vec![("content-type".into(), "image/svg+xml".into())],
                body: PIC.replace("/>", "><path fill='#00f' d='M0 0h20v20H0z'/></svg>").into(),
                url,
                redirects: vec![],
                status_text: String::new(),
                tainting: crate::Tainting::Basic,
                nav: None,
            }));
            run(&mut p, "картинка кадра не заказала", &|_| watch.state(0).generation != old);
            // Ответов страница больше не ждёт: остаётся тишина сети, у первой страницы — ещё далёкий таймер.
            run(&mut p, "страница не затихла", &|p| p.next_work().is_none_or(|d| d > Duration::from_secs(100)));
            let mut asks = Vec::new();
            let mut last = before;
            for n in (200..=20_000).step_by(100) {
                let (asked, shown) = look(&mut p, n);
                last = shown;
                if asked {
                    asks.push(n);
                }
                if shown != before {
                    break;
                }
            }
            COST.set(None);
            HELD.set(None);
            AHEAD.set(0);
            assert_eq!(last.map(|f| f.1), Some([255, 0, 0]), "{work}: картинки в окне нет, просьбы {:?}", log.borrow());
            assert_eq!(asks, want, "{work}: просьбы {:?}", log.borrow());
        }
    }

    #[test]
    fn capture_fits_before_page_work() {
        let ms = Duration::from_millis;
        for (costs, due, want) in [
            (&[][..], None, true),
            (&[], Some(9), true),
            (&[], Some(8), false),
            (&[], Some(0), false),
            // Холодный съём ещё не цена.
            (&[90, 90], Some(16), true),
            (&[90, 90, 90], Some(90), false),
            (&[90, 90, 90], Some(91), true),
            (&[90, 90, 90], None, true),
            (&[3, 90, 3, 3], Some(4), true),
            (&[3, 3, 3], Some(3), false),
            // Прежние цены вытесняются.
            (&[90, 90, 90, 90, 90, 90, 90, 90, 5, 5, 5, 5, 5], Some(16), true),
        ] {
            let mut c = Costs::default();
            costs.iter().for_each(|&x| c.add(ms(x)));
            assert_eq!(c.fit(due.map(ms)), want, "{costs:?} {due:?}");
        }
    }
}
