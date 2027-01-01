//! Таймеры стадий потока (`UNTRA_STAGES=1`): время и число входов в стиль, вёрстку, растр, JS и
//! работу шрифтов. Только диагностика в stderr: страница их не видит, ход работы они не меняют.
//! Без переменной (или при `0`/пустой) каждая точка замера — одна проверка флага.
//!
//! Время — включительное: вложенная стадия входит и в объемлющую (подбор шрифта внутри вёрстки
//! считается и там, и там); повторный вход в ту же стадию (рекурсия) время не удваивает.

use std::cell::{Cell, RefCell};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Стадия работы потока.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Вычисление стилей (каскад, наследование, пересчёт после инвалидаций).
    Style,
    /// Поиск изображений стилей документа (`url()` фонов и т. п. по всем элементам).
    StyleImages,
    /// Раскладка документа целиком (включает стиль, шрифты и замер текста внутри неё).
    Layout,
    /// Сборка дерева боксов раскладки.
    BoxTree,
    /// Раскладка боксов (Taffy и строчные контексты).
    Flow,
    /// Команды отрисовки по раскладке (`Layout::paint`) и список отображения.
    Paint,
    /// Растр списка отображения и кодирование снимка.
    Raster,
    /// Исполнение JS (ставит вызывающий: задачи, колбэки, микрозадачи).
    Js,
    /// Индекс каталога шрифтов (`--fonts-dir`): обход, кэш метаданных, разбор файлов.
    FontIndex,
    /// Подбор гарнитуры семейства (менеджер шрифтов ОС или каталог; FreeType/DirectWrite).
    FontMatch,
    /// Подбор запасного шрифта для символа (промах кэша).
    FontFallback,
    /// Формирование текста HarfBuzz (замер и отрисовка).
    Shape,
    /// Копии таблиц sfnt гарнитуры (`EBLC`/`EBSC`/`gasp`/`OS/2`…).
    FontTables,
    /// Маска глифа DirectWrite (промах кэша масок: контур, хинтинг, покрытие).
    GlyphMask,
    /// Интерпретатор хинтинга TrueType для (гарнитура, размер): данные шрифта и программы.
    Hinter,
}

const STAGES: [Stage; 15] = [
    Stage::Style,
    Stage::StyleImages,
    Stage::Layout,
    Stage::BoxTree,
    Stage::Flow,
    Stage::Paint,
    Stage::Raster,
    Stage::Js,
    Stage::FontIndex,
    Stage::FontMatch,
    Stage::FontFallback,
    Stage::Shape,
    Stage::FontTables,
    Stage::GlyphMask,
    Stage::Hinter,
];

impl Stage {
    fn name(self) -> &'static str {
        match self {
            Stage::Style => "style",
            Stage::StyleImages => "style-images",
            Stage::Layout => "layout",
            Stage::BoxTree => "boxtree",
            Stage::Flow => "flow",
            Stage::Paint => "paint",
            Stage::Raster => "raster",
            Stage::Js => "js",
            Stage::FontIndex => "font-index",
            Stage::FontMatch => "font-match",
            Stage::FontFallback => "font-fallback",
            Stage::Shape => "shape",
            Stage::FontTables => "font-tables",
            Stage::GlyphMask => "glyph-mask",
            Stage::Hinter => "hinter",
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Total {
    time: Duration,
    count: u64,
    depth: u32,
}

thread_local! {
    static TOTALS: RefCell<[Total; STAGES.len()]> = RefCell::new([Total::default(); STAGES.len()]);
    static LAST: Cell<Option<Instant>> = const { Cell::new(None) };
}

fn start() -> &'static Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now)
}

/// Таймеры включены (`UNTRA_STAGES` задана и не `0`); читается один раз на процесс.
pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("UNTRA_STAGES").is_some_and(|v| !v.is_empty() && v != "0");
        if on {
            start();
        }
        on
    })
}

/// Замер стадии до конца области видимости.
#[must_use = "стадия замеряется до сброса значения"]
pub struct Span {
    at: Option<(usize, Instant)>,
}

/// Начинает замер стадии `stage` на этом потоке (выключено — пустой замер).
pub fn span(stage: Stage) -> Span {
    if !enabled() {
        return Span { at: None };
    }
    enter(stage)
}

fn enter(stage: Stage) -> Span {
    let i = STAGES.iter().position(|s| *s == stage).unwrap_or(0);
    TOTALS.with(|t| {
        let mut t = t.borrow_mut();
        t[i].count += 1;
        t[i].depth += 1;
    });
    Span { at: Some((i, Instant::now())) }
}

impl Drop for Span {
    fn drop(&mut self) {
        let Some((i, t0)) = self.at else { return };
        let took = t0.elapsed();
        TOTALS.with(|t| {
            let mut t = t.borrow_mut();
            t[i].depth -= 1;
            if t[i].depth == 0 {
                t[i].time += took;
            }
        });
    }
}

/// Строка итогов потока в stderr после события `event` (своя длительность `took`):
/// `untra-stages <с от старта> <поток> <событие> <мс> | <стадия> <с>/<входов> …` — итоги с начала
/// потока, только ненулевые стадии. Выключено — ничего.
pub fn report(event: &str, took: Duration) {
    if !enabled() {
        return;
    }
    let now = Instant::now();
    let since = now.duration_since(*start()).as_secs_f64();
    let gap = LAST.with(|l| l.replace(Some(now))).map(|l| now.duration_since(l).as_secs_f64());
    let thread = std::thread::current();
    let mut line = format!(
        "untra-stages {since:.3}s {} {event} {}ms",
        thread.name().unwrap_or("?"),
        took.as_millis()
    );
    if let Some(gap) = gap {
        line.push_str(&format!(" (previous line {gap:.3}s ago)"));
    }
    line.push_str(" |");
    TOTALS.with(|t| {
        for (s, v) in STAGES.iter().zip(t.borrow().iter()) {
            if v.count > 0 {
                line.push_str(&format!(" {} {:.3}s/{}", s.name(), v.time.as_secs_f64(), v.count));
            }
        }
    });
    eprintln!("{line}");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Выключено (тесты не задают `UNTRA_STAGES`): замер ничего не копит.
    #[test]
    fn disabled_span_is_empty() {
        if enabled() {
            return;
        }
        let s = span(Stage::Layout);
        assert!(s.at.is_none());
    }

    /// Повторный вход в стадию считается входом, но время — только внешнего замера.
    #[test]
    fn nested_same_stage_counts_entries_not_time_twice() {
        let total = || TOTALS.with(|t| t.borrow()[0]);
        let outer = enter(Stage::Style);
        {
            let _inner = enter(Stage::Style);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(total().time, Duration::ZERO);
        drop(outer);
        let t = total();
        assert_eq!((t.count, t.depth), (2, 0));
        assert!(t.time >= Duration::from_millis(5) && t.time < Duration::from_millis(10_000));
    }
}
