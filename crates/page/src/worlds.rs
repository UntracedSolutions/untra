//! Изолированные миры страницы (ADR 060, Blink `DOMWrapperWorld` инспектора) и скрипты
//! нового документа (CDP `Page.addScriptToEvaluateOnNewDocument`, Blink
//! `InspectorInjectedScriptManager`): типы интерфейса и состояние, которое ведут кадры
//! (`frames.rs`).

use untra_js_core::glue::{self, GlobalRef};
use untra_js_core::v8;

/// Кадр страницы: главный ([`FrameId::MAIN`]) или вложенный (номера с 1, не
/// переиспользуются; навигация кадра номер не меняет).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct FrameId(pub(crate) u64);

impl FrameId {
    /// Главный кадр страницы.
    pub const MAIN: FrameId = FrameId(0);

    pub fn get(self) -> u64 {
        self.0
    }
}

/// Контекст исполнения (CDP `Runtime.ExecutionContextId`): главный мир окна кадра или
/// изолированный мир. Номера с 1 на странице, не переиспользуются: новый документ кадра —
/// новые контексты.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ContextId(pub(crate) u64);

impl ContextId {
    pub fn get(self) -> u64 {
        self.0
    }
}

/// Скрипт нового документа ([`crate::Page::add_script_to_evaluate_on_new_document`]); номера
/// с 1, по ним — порядок исполнения (Blink `InjectScripts`: по возрастанию номера).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct ScriptId(pub(crate) u64);

impl ScriptId {
    pub fn get(self) -> u64 {
        self.0
    }
}

/// Описание контекста (CDP `Runtime.ExecutionContextDescription`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecutionContext {
    pub id: ContextId,
    pub frame: FrameId,
    /// Имя изолированного мира; `None` — главный мир (`auxData.isDefault`).
    pub world: Option<String>,
    /// Происхождение документа окна (ASCII-сериализация, `null` — непрозрачное).
    pub origin: String,
}

/// Событие контекстов (CDP `Runtime.executionContextCreated` / `executionContextDestroyed`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContextEvent {
    Created(ExecutionContext),
    Destroyed(ContextId),
}

/// Скрипт нового документа: исходник и мир (`None` — главный).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InitScript {
    pub id: ScriptId,
    pub source: String,
    pub world: Option<String>,
}

/// Состояние автоматизации вкладки, переносимое на следующую навигацию верхнего уровня
/// (новая [`crate::Page`]): скрипты нового документа и изолированные миры главного кадра
/// (Blink `LocalWindowProxyManager::UpdateDocument` пересоздаёт контексты миров кадра в
/// новом документе). Странице не видно.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Automation {
    pub(crate) scripts: Vec<InitScript>,
    pub(crate) next_script: u64,
    /// Миры главного кадра: имя и `grant_universal_access`.
    pub(crate) worlds: Vec<(String, bool)>,
    /// Последний номер контекста вкладки: номера не повторяются и на следующей странице.
    pub(crate) next_context: u64,
    /// Привязки (`Runtime.addBinding`) по сессиям.
    pub(crate) bindings: crate::binding::Bindings,
}

impl Automation {
    /// Добавляет скрипт нового документа; `world` пустой или `None` — главный мир.
    pub fn add_script(&mut self, source: &str, world: Option<&str>) -> ScriptId {
        self.next_script += 1;
        let id = ScriptId(self.next_script);
        let world = world.filter(|w| !w.is_empty()).map(str::to_owned);
        self.scripts.push(InitScript { id, source: source.to_owned(), world });
        id
    }

    /// Снимает скрипт; `false` — такого нет.
    pub fn remove_script(&mut self, id: ScriptId) -> bool {
        let before = self.scripts.len();
        self.scripts.retain(|s| s.id != id);
        self.scripts.len() != before
    }

    pub fn scripts(&self) -> &[InitScript] {
        &self.scripts
    }

    /// [`crate::Page::set_runtime`] без страницы.
    pub fn set_runtime(&mut self, session: &str, on: bool) {
        self.bindings.set_runtime(session, on);
    }

    /// [`crate::Page::add_binding`] без страницы: получат контексты будущих.
    pub fn add_binding(&mut self, session: &str, name: &str, context_name: Option<&str>) {
        self.bindings.persist(session, name, context_name);
    }

    pub fn remove_binding(&mut self, session: &str, name: &str) {
        self.bindings.remove(session, name);
    }

    /// Сессия инструмента закрыта.
    pub fn close_session(&mut self, session: &str) {
        self.bindings.close(session);
    }

    /// Стек новых ошибок запоминается, пока у какой-нибудь сессии действует `Runtime.enable`
    /// (V8 `V8Debugger::setMaxCallStackSizeToCapture`; 200 — `kDefaultMaxCallStackSizeToCapture`).
    pub(crate) fn capture_error_stacks(&self, scope: &mut v8::PinScope<'_, '_>) {
        scope.set_capture_stack_trace_for_uncaught_exceptions(self.bindings.runtime_enabled(), 200);
    }

    /// Изолированные миры главного кадра: имя и `grant_universal_access`.
    pub fn worlds(&self) -> &[(String, bool)] {
        &self.worlds
    }
}

/// Изолированный мир изолята по имени (Blink `EnsureInspectorIsolatedWorldWithName`: один
/// мир на имя, контексты — по кадрам).
pub(crate) struct World {
    pub name: String,
    pub id: glue::WorldId,
    /// Последний `grant_universal_access` (Blink `SetIsolatedWorldSecurityOrigin`).
    pub grant: bool,
}

/// Живой контекст кадра.
pub(crate) struct Ctx {
    /// Номер; 0 — контекст ещё не объявлен ([`State::announce`]): в Blink его пока нет.
    pub id: ContextId,
    pub frame: FrameId,
    /// Номер мира в [`State::worlds`]; `None` — главный мир.
    pub world: Option<usize>,
    pub origin: String,
    /// Контекст изолированного мира (главный находится по окну кадра).
    pub context: Option<GlobalRef<v8::Context>>,
}

impl Ctx {
    pub fn announced(&self) -> bool {
        self.id.0 != 0
    }
}

/// Состояние миров и скриптов страницы.
#[derive(Default)]
pub(crate) struct State {
    pub worlds: Vec<World>,
    pub contexts: Vec<Ctx>,
    pub next_context: u64,
    pub automation: Automation,
    /// Журнал событий контекстов; `None` — не ведётся.
    pub events: Option<Vec<ContextEvent>>,
    /// Число событий, уже забранных из журнала.
    pub events_taken: usize,
    /// Удалённые объекты (CDP `RemoteObjectId`): снимаются вместе с контекстом.
    pub remotes: crate::remote::Table,
    /// Журнал консоли страницы: записи снятых контекстов теряют контекст и аргументы.
    pub console: crate::console::ConsoleLog,
}

impl State {
    pub fn describe(&self, c: &Ctx) -> ExecutionContext {
        ExecutionContext {
            id: c.id,
            frame: c.frame,
            world: c.world.map(|i| self.worlds[i].name.clone()),
            origin: c.origin.clone(),
        }
    }

    /// Новый контекст в таблице, не объявленный.
    pub fn add(&mut self, frame: FrameId, world: Option<usize>, origin: String, context: Option<GlobalRef<v8::Context>>) {
        self.contexts.push(Ctx { id: ContextId(0), frame, world, origin, context });
    }

    /// Объявляет контекст мира `world` кадра `frame` (один раз): номер, место в порядке создания
    /// и запись журнала — в момент, когда контекст создаёт Blink. Нет контекста — `None`.
    pub fn announce(&mut self, frame: FrameId, world: Option<usize>) -> Option<ContextId> {
        let i = self.contexts.iter().position(|c| c.frame == frame && c.world == world)?;
        if self.contexts[i].announced() {
            return Some(self.contexts[i].id);
        }
        let mut c = self.contexts.remove(i);
        self.next_context += 1;
        c.id = ContextId(self.next_context);
        let event = ContextEvent::Created(self.describe(&c));
        if let Some(log) = self.events.as_mut() {
            log.push(event);
        }
        let id = c.id;
        self.contexts.push(c);
        Some(id)
    }

    /// Создание контекста главного мира кадра глазами Blink (`DidCreateMainWorldContext` →
    /// `InjectScripts`): объявлены он и контексты миров скриптов нового документа.
    pub fn expose(&mut self, frame: FrameId) {
        if self.is_announced(frame) {
            return;
        }
        self.announce(frame, None);
        let names: Vec<String> = self.automation.scripts.iter().filter_map(|s| s.world.clone()).collect();
        for name in names {
            if let Some(world) = self.world_named(&name) {
                self.announce(frame, Some(world));
            }
        }
    }

    /// Контекст главного мира кадра объявлен.
    pub fn is_announced(&self, frame: FrameId) -> bool {
        self.find(frame, None).is_some_and(Ctx::announced)
    }

    /// Забирает журнал событий контекстов: номер первого и события.
    pub fn take_events(&mut self) -> (usize, Vec<ContextEvent>) {
        let events = self.events.as_mut().map(std::mem::take).unwrap_or_default();
        let first = self.events_taken;
        self.events_taken += events.len();
        (first, events)
    }

    /// Снимает контексты кадра `frame` (все или только изолированных миров). Второе — исходы их ожиданий: случились
    /// после снятия.
    pub fn remove_frame(&mut self, frame: FrameId) -> (Vec<Ctx>, Vec<crate::remote::Settled>) {
        let (gone, keep): (Vec<Ctx>, Vec<Ctx>) = std::mem::take(&mut self.contexts).into_iter().partition(|c| c.frame == frame);
        self.contexts = keep;
        let ids: Vec<ContextId> = gone.iter().filter(|c| c.announced()).map(|c| c.id).collect();
        let ended = self.remotes.drop_contexts(&ids);
        self.console.context_destroyed(&ids);
        if let Some(log) = self.events.as_mut() {
            log.extend(ids.iter().map(|id| ContextEvent::Destroyed(*id)));
        }
        (gone, ended)
    }

    pub fn find(&self, frame: FrameId, world: Option<usize>) -> Option<&Ctx> {
        self.contexts.iter().find(|c| c.frame == frame && c.world == world)
    }

    pub fn world_named(&self, name: &str) -> Option<usize> {
        self.worlds.iter().position(|w| w.name == name)
    }
}
