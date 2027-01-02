//! Потеря контекста страницей и восстановление (`WEBGL_lose_context`; Blink `webgl_rendering_context_base.cc`:
//! `DispatchContextLostEvent`, `ForceRestoreContext`, `MaybeRestoreContext`).

use super::*;
use untra_js::event_loop::post_task;

/// Восстановление контекста: что решила страница в `webglcontextlost` и заказанная задача.
#[derive(Default)]
pub(super) struct Restore {
    /// `restore_allowed_`: событие отменено (`preventDefault`).
    allowed: Cell<bool>,
    /// `restore_timer_` взведён.
    scheduled: Cell<bool>,
    /// Место в `ForciblyEvictedContexts` (`AddToEvictedList`): порядок вытеснения, 0 — не в списке.
    evicted: Cell<u64>,
}

thread_local! {
    /// Вытеснений в потоке (`generation` в `AddToEvictedList`).
    static EVICTIONS: Cell<u64> = const { Cell::new(0) };
}

/// Контекст собран (`RestoreEvictedContext`): пока живых меньше предела, возвращается вытесненный раньше всех;
/// те, чьё `webglcontextlost` не отменено, из списка выбывают.
pub(super) fn restore_evicted(cx: &mut Scope<'_, '_>) {
    let Some(win) = crate::node::current_window(cx) else { return };
    loop {
        let (mut live, mut first) = (0, None);
        each_context(cx, win, |c| {
            live += usize::from(!c.lost());
            if let Some(n) = c.restoring().map(|r| r.evicted.get()).filter(|&n| n != 0)
                && first.is_none_or(|(m, _)| n < m)
            {
                first = Some((n, c));
            }
        });
        let Some((_, c)) = first.filter(|_| live < MAX_ACTIVE_CONTEXTS) else { return };
        let Some(r) = c.restoring() else { return };
        r.evicted.set(0);
        if r.allowed.get() {
            GlObject::restore(c, cx);
            return;
        }
    }
}

impl GlObject {
    /// Событие контекста `name` на холсте; `true` — страница его отменила.
    fn context_event<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &str) -> bool {
        let Some(canvas) = this.canvas.get(cx) else { return false };
        let init = untra_bindings::EventInit { bubbles: false, cancelable: true, composed: false };
        let e = Event::new(cx, EventKind::WebGlContext, name.into(), &init, true);
        !crate::events::dispatch(cx, crate::events::Target::Node(canvas), e, None)
    }

    /// `drawingBufferColorSpace`, `unpackColorSpace`.
    pub(super) fn spaces(&self) -> [PredefinedColorSpace; 2] {
        match &self.kind {
            Kind::Context { spaces, .. } => spaces.get(),
            _ => [PredefinedColorSpace::Srgb; 2],
        }
    }

    /// Запись пространства `i` (Blink `ValidateAndConvertColorSpace`): `rec2020`, `rec2100-*` — за
    /// неотгруженными флагами `CanvasHDR`, `ColorSpaceRec2100Linear`. Перевода цвета пока нет.
    pub(super) fn set_space(&self, i: usize, v: PredefinedColorSpace) -> Fallible<()> {
        use PredefinedColorSpace as S;
        let name = match v {
            S::Srgb | S::DisplayP3 | S::SrgbLinear | S::DisplayP3Linear => "",
            S::Rec2020 => "rec2020",
            S::Rec2100Hlg => "rec2100-hlg",
            S::Rec2100Pq => "rec2100-pq",
            S::Rec2100Linear => "rec2100-linear",
        };
        if !name.is_empty() {
            return Err(untra_js::Error::Type(format!("The provided value '{name}' is not a valid enum value of the type PredefinedColorSpace.")));
        }
        if let Kind::Context { spaces, .. } = &self.kind {
            let mut s = spaces.get();
            s[i] = v;
            spaces.set(s);
        }
        Ok(())
    }

    /// Вытеснен пределом живых контекстов (`AddToEvictedList`).
    pub(super) fn evicted(&self) {
        if let Some(r) = self.restoring() {
            r.evicted.set(EVICTIONS.replace(EVICTIONS.get() + 1) + 1);
        }
    }

    fn restoring(&self) -> Option<&Restore> {
        match &self.kind {
            Kind::Context { restore, .. } => Some(restore),
            _ => None,
        }
    }

    /// `ForceLostContext`, `DispatchContextLostEvent`: `webglcontextlost` (отменяемое) на холсте —
    /// всегда отдельной задачей.
    pub(super) fn post_context_lost<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let this = untra_js::Root::new(this);
        post_task(cx, TaskSource::DomManipulation, move |cx| {
            let this = this.get(cx);
            let prevented = Self::context_event(this, cx, "webglcontextlost");
            if let Some(r) = this.restoring() {
                r.allowed.set(prevented);
            }
            Ok(())
        });
    }

    /// `ForceRestoreContext`: восстановление — отдельной задачей и только если `webglcontextlost` отменён.
    pub(super) fn restore<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let Some(r) = this.restoring() else { return };
        if !this.lost() {
            this.synthesize(wg::consts::INVALID_OPERATION);
            return;
        }
        if !r.allowed.get() {
            if this.gl(|g| g.lost_mode()) == Some(wg::LostMode::Page) {
                this.synthesize(wg::consts::INVALID_OPERATION);
            }
            return;
        }
        if r.scheduled.replace(true) {
            return;
        }
        let root = untra_js::Root::new(this);
        post_task(cx, TaskSource::DomManipulation, move |cx| {
            let this = root.get(cx);
            if let Some(r) = this.restoring() {
                r.scheduled.set(false);
            }
            Self::maybe_restore(this, cx);
            Ok(())
        });
    }

    /// `MaybeRestoreContext`: новый контекст с прежними атрибутами; объекты прежнего к нему не относятся.
    fn maybe_restore<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let Some(r) = this.restoring().filter(|r| r.allowed.get() && this.lost()) else { return };
        let Some(canvas) = this.canvas.get(cx) else { return };
        // Холст документа без окна (`GetFrame() == nullptr`) не восстанавливается.
        let Some(doc) = Node::owner_document(canvas, cx).filter(|d| crate::node::window_of(cx, *d).is_some()) else { return };
        let (w, h) = crate::canvas::canvas_size(cx, &canvas);
        if !this.gl(|g| g.restore(w, h).is_ok()) {
            this.synthesize(wg::consts::INVALID_OPERATION);
            return;
        }
        r.allowed.set(false);
        r.evicted.set(0);
        activate(cx, doc, this);
        this.life.set(this.life.get() + 1);
        this.tag.set(0);
        while this.bound.len(cx) > 0 {
            this.bound.remove(cx, 0);
        }
        this.bound_keys.borrow_mut().clear();
        // `WebGLExtension::Lose(false)`: прежние объекты расширений недействительны, `WEBGL_lose_context` живёт.
        let mut i = 0;
        while let Some(e) = this.extensions.get(cx, i) {
            if matches!(e.kind, Kind::Extension("WEBGL_lose_context", _)) {
                i += 1;
            } else {
                e.owner.set(cx, None);
                this.extensions.remove(cx, i);
            }
        }
        this.mark_flushed();
        Self::drew(this, cx);
        Self::context_event(this, cx, "webglcontextrestored");
    }
}

impl untra_bindings::WebGLLoseContextMethods<Dom> for GlObject {
    fn lose_context<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let Some(c) = this.owner.get(cx) else { return };
        if c.gl(|g| g.lose_context(wg::LostMode::Page)) {
            GlObject::post_context_lost(c, cx);
        }
    }
    fn restore_context<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        if let Some(c) = this.owner.get(cx) {
            GlObject::restore(c, cx);
        }
    }
}
