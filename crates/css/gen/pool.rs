//! Общие пулы для таблиц без указателей: строки — одной строкой, списки — одним массивом;
//! запись таблицы хранит смещение и длину (`.rodata`, а не `.data.rel.ro` с перемещениями).

use std::fmt::Write as _;

/// Все строки таблицы подряд; одинаковые и вложенные друг в друга делят место.
#[derive(Default)]
pub struct StrPool {
    s: String,
}

impl StrPool {
    /// Смещение и длина строки в пуле.
    pub fn add(&mut self, x: &str) -> (usize, usize) {
        assert!(
            x.len() < usize::from(u16::MAX),
            "строка пула длиной {} не помещается в u16 (u16::MAX — «нет строки»)",
            x.len()
        );
        let at = self.s.find(x).unwrap_or_else(|| {
            let at = self.s.len();
            self.s.push_str(x);
            at
        });
        (at, x.len())
    }

    pub fn emit(&self, name: &str) -> String {
        format!("pub(crate) static {name}: &str = {:?};\n", self.s)
    }
}

/// Элементы всех списков таблицы подряд; повторяющийся список — ссылка на уже лежащий.
pub struct ListPool<T> {
    v: Vec<T>,
}

impl<T> Default for ListPool<T> {
    fn default() -> Self {
        Self { v: Vec::new() }
    }
}

impl<T: PartialEq + Clone> ListPool<T> {
    /// Смещение и число элементов списка в пуле.
    pub fn add(&mut self, x: &[T]) -> (usize, usize) {
        if x.is_empty() {
            return (0, 0);
        }
        let at = self
            .v
            .windows(x.len())
            .position(|w| w == x)
            .unwrap_or_else(|| {
                let at = self.v.len();
                self.v.extend_from_slice(x);
                at
            });
        (at, x.len())
    }

    pub fn emit(&self, name: &str, ty: &str, item: impl Fn(&T) -> String) -> String {
        let mut o = String::new();
        let _ = writeln!(o, "pub(crate) static {name}: [{ty}; {}] = [", self.v.len());
        for x in &self.v {
            let _ = writeln!(o, "    {},", item(x));
        }
        o.push_str("];\n");
        o
    }
}
