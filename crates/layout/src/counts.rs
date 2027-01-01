//! Счётчики работы раскладки на потоке: цена перераскладки в тестах (`layout_counts_for_testing`).

use std::cell::Cell;

use crate::Refusal;

/// Сколько работы сделала раскладка на этом потоке с его начала.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LayoutCounts {
    /// Сборок дерева боксов (`BoxTree::build`).
    pub builds: u64,
    /// Полных проходов Taffy от окна (`BoxTree::compute`, без прохода без сдвигов).
    pub computes: u64,
    /// Сборов элементов строчных контекстов (`prepared`).
    pub prepares: u64,
    /// Разрывов строк строчных контекстов (`ifc_in` дальше короткого пути).
    pub line_layouts: u64,
    /// Замеров блочных контейнеров раскладкой (`BoxTree::measure_by_layout`).
    pub measures_by_layout: u64,
    /// Итоговых раскладок, взятых из замера раскладкой без повторного обхода.
    pub measured_hits: u64,
    /// Раскладок боксов без кэша (`RunMode::PerformLayout`, `BoxTree::count_perform`).
    pub performs: u64,
    /// Перераскладок сохранённого дерева (`relayout_natural`).
    pub relayouts: u64,
    /// Частичных раскладок после правки документа (`relayout_partial`).
    pub partials: u64,
    /// Отказов от частичной раскладки по причинам (`Refusal as usize`).
    pub refusals: [u64; Refusal::ALL.len()],
    /// Вычислений боксов без кэша: раскладок и замеров.
    pub uncached: u64,
    /// Работа ради `filter` и `mix-blend-mode`: разборы значений и поиски смешивающихся потомков.
    pub effects: u64,
    /// Сбросов запомненных раскладок у соседей снятых плавающих (`BoxTree::graft`).
    pub float_resets: u64,
    /// Плоскостей 3D-сцен, упорядоченных по глубине.
    pub planes: u64,
    /// Скрытых обратных сторон, запомненных у боксов мимо цепочки контейнеров (`Layout::find_escapes`).
    pub escapes: u64,
}

impl LayoutCounts {
    /// Работа между снимком `before` и этим.
    pub fn since(self, before: LayoutCounts) -> LayoutCounts {
        LayoutCounts {
            builds: self.builds - before.builds,
            computes: self.computes - before.computes,
            prepares: self.prepares - before.prepares,
            line_layouts: self.line_layouts - before.line_layouts,
            measures_by_layout: self.measures_by_layout - before.measures_by_layout,
            measured_hits: self.measured_hits - before.measured_hits,
            performs: self.performs - before.performs,
            relayouts: self.relayouts - before.relayouts,
            partials: self.partials - before.partials,
            refusals: std::array::from_fn(|i| self.refusals[i] - before.refusals[i]),
            uncached: self.uncached - before.uncached,
            effects: self.effects - before.effects,
            float_resets: self.float_resets - before.float_resets,
            planes: self.planes - before.planes,
            escapes: self.escapes - before.escapes,
        }
    }

    /// Раскладки `f` сбрасывают перед каждым проходом все запомненные раскладки боксов — образец
    /// для сверки точного сброса (`BoxTree::invalidate`).
    pub fn with_full_reset<R>(f: impl FnOnce() -> R) -> R {
        struct Restore(bool);
        impl Drop for Restore {
            fn drop(&mut self) {
                FULL_RESET.set(self.0);
            }
        }
        let _restore = Restore(FULL_RESET.replace(true));
        f()
    }
}

thread_local! {
    static FULL_RESET: Cell<bool> = const { Cell::new(false) };
    static COUNTS: Cell<LayoutCounts> = const {
        Cell::new(LayoutCounts {
            builds: 0,
            computes: 0,
            prepares: 0,
            line_layouts: 0,
            measures_by_layout: 0,
            measured_hits: 0,
            performs: 0,
            relayouts: 0,
            partials: 0,
            refusals: [0; Refusal::ALL.len()],
            uncached: 0,
            effects: 0,
            float_resets: 0,
            planes: 0,
            escapes: 0,
        })
    };
}

pub(crate) fn add(f: impl FnOnce(&mut LayoutCounts)) {
    COUNTS.with(|c| {
        let mut v = c.get();
        f(&mut v);
        c.set(v);
    });
}

/// Счётчики потока с его начала; разность двух снимков — цена раскладки между ними.
#[doc(hidden)]
pub fn layout_counts_for_testing() -> LayoutCounts {
    COUNTS.with(Cell::get)
}

pub(crate) fn full_reset() -> bool {
    FULL_RESET.get()
}
