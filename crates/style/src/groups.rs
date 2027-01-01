//! Раскладка полей `ComputedStyle` по группам (как `ComputedStyleBase` Blink): группа — значение
//! `field_group` из `css_properties.json5` и `computed_style_extra_fields.json5` с отдельными
//! копиями для наследуемых и ненаследуемых полей. Таблицы строит `build.rs`.

use css::PropertyId;

/// Группа полей. Ключ — `field_group` как в json5 (`box`, `svg->geometry`; `*` — редкие поля,
/// пустая строка — поля самого `ComputedStyleBase`) и признак наследования.
pub(crate) struct Group {
    pub inherited: bool,
    pub len: usize,
}

/// Дополнительное поле (`computed_style_extra_fields.json5`): имя, место, `field_template`,
/// `default_value`.
pub(crate) struct Extra {
    name: S,
    pub at: (u16, u16),
    template: S,
    default: S,
}

/// Строка пула `EXTRA_STR`: смещение и длина (`l == u16::MAX` — нет строки).
#[derive(Clone, Copy)]
pub(crate) struct S {
    o: u32,
    l: u16,
}

impl S {
    fn opt(self) -> Option<&'static str> {
        (self.l != u16::MAX).then(|| &EXTRA_STR[self.o as usize..self.o as usize + self.l as usize])
    }
}

impl Extra {
    pub fn name(&self) -> &'static str {
        self.name.opt().expect("build.rs всегда кладёт имя в пул")
    }

    pub fn template(&self) -> Option<&'static str> {
        self.template.opt()
    }

    pub fn default(&self) -> Option<&'static str> {
        self.default.opt()
    }
}

include!(concat!(env!("OUT_DIR"), "/groups.rs"));

const _: () = assert!(SLOTS.len() == PropertyId::COUNT);

pub(crate) struct Layout {
    pub groups: &'static [Group],
    /// Место longhand-а по `PropertyId::index`: (группа, слот).
    pub slots: &'static [Option<(u16, u16)>],
    pub extra: &'static [Extra],
}

pub(crate) fn layout() -> &'static Layout {
    static L: Layout = Layout {
        groups: &GROUPS,
        slots: &SLOTS,
        extra: &EXTRA,
    };
    &L
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Таблица построена в порядке `PropertyId`: место есть ровно у longhand-ов (не алиасов),
    /// наследование группы совпадает со свойством, места не пересекаются и заполняют группы.
    #[test]
    fn table_matches_property_ids() {
        let l = layout();
        let mut used: Vec<Vec<bool>> = l.groups.iter().map(|g| vec![false; g.len]).collect();
        for p in PropertyId::all() {
            assert_eq!(SLOT_NAMES[p.index()], p.source_name());
            let at = l.slots[p.index()];
            assert_eq!(at.is_some(), !p.is_alias() && p.is_longhand(), "{p:?}");
            if let Some((g, s)) = at {
                assert_eq!(l.groups[g as usize].inherited, p.inherited(), "{p:?}");
                let u = &mut used[g as usize][s as usize];
                assert!(!*u, "{p:?}");
                *u = true;
            }
        }
        for e in l.extra {
            let u = &mut used[e.at.0 as usize][e.at.1 as usize];
            assert!(!*u, "{}", e.name());
            *u = true;
        }
        assert!(used.iter().flatten().all(|&u| u));
    }
}
