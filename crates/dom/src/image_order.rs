//! Порядок загрузки изображений стиля одного элемента: Blink обходит
//! `HashSet<CSSPropertyID> pending_image_properties_`
//! (`ElementStyleResources::LoadPendingImages`, element_style_resources.cc:451), то есть ячейки
//! таблицы по порядку.
//!
//! Ключ — номер `CSSPropertyID` (`PropertyId::index()` + 2: `css_properties.py` нумерует свойства
//! с 2), вставка — по возрастанию номера (`StyleCascade::ApplyMatchResult` обходит битовую маску
//! свойств). Хеш — целочисленное перемешивание Т. Вана. Таблица — поведение `WTF::HashTable`
//! (LGPL, код не перенесён, только параметры): открытая адресация, начальный размер 8, удвоение,
//! когда ключей не меньше половины ячеек, зондирование `i += k` (k = 1, 2, 3…) по маске размера,
//! перенос при росте — в порядке старых ячеек. Удалений нет.

use untra_css::PropertyId;

/// Номер `CSSPropertyID`.
fn property_number(p: PropertyId) -> u32 {
    p.index() as u32 + 2
}

fn hash(mut k: u32) -> u32 {
    k = k.wrapping_add(!(k << 15));
    k ^= k >> 10;
    k = k.wrapping_add(k << 3);
    k ^= k >> 6;
    k = k.wrapping_add(!(k << 11));
    k ^ (k >> 16)
}

fn insert(table: &mut [Option<PropertyId>], p: PropertyId) {
    let mask = table.len() - 1;
    let mut i = hash(property_number(p)) as usize & mask;
    let mut k = 0;
    while table[i].is_some() {
        k += 1;
        i = (i + k) & mask;
    }
    table[i] = Some(p);
}

/// Свойства (без повторов) в порядке обхода `HashSet<CSSPropertyID>`.
pub(crate) fn load_order(mut props: Vec<PropertyId>) -> Vec<PropertyId> {
    props.sort_by_key(|&p| property_number(p));
    let mut table = vec![None; 8];
    for (n, &p) in props.iter().enumerate() {
        insert(&mut table, p);
        if (n + 1) * 2 >= table.len() {
            let mut grown = vec![None; table.len() * 2];
            for q in table.into_iter().flatten() {
                insert(&mut grown, q);
            }
            table = grown;
        }
    }
    table.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::load_order;
    use untra_css::PropertyId;

    /// Порядок `Network.requestWillBeSent` в Chrome for Testing 157.0.8103.78 linux64 для одного
    /// `div` с `url()` в каждом из свойств слева (`Page.navigate` на `file://`). Наборы
    /// — с коллизиями и с ростом таблицы до 16 и 32 ячеек.
    #[test]
    fn chrome_order() {
        let id = |n: &str| {
            PropertyId::from_name(match n {
                "bg" => "background-image",
                "bi" => "border-image-source",
                "ct" => "content",
                "cur" => "cursor",
                "li" => "list-style-image",
                "mk" => "mask-image",
                "so" => "shape-outside",
                "rf" => "-webkit-box-reflect",
                _ => "-webkit-mask-box-image-source",
            })
            .expect("свойство")
        };
        for (set, want) in [
            ("bg li", "li bg"),
            ("bg bi li", "li bi bg"),
            ("li bi bg", "li bi bg"),
            ("bg cur mb", "bg cur mb"),
            ("mb cur bg", "bg cur mb"),
            ("bg cur li", "li bg cur"),
            ("bg ct li", "ct li bg"),
            ("bg bi cur li", "bi bg li cur"),
            ("bg mk so li", "bg so li mk"),
            ("bg bi cur li mb", "bi bg li cur mb"),
            ("bg bi cur li mb rf", "bi bg rf li cur mb"),
            ("bg bi ct cur li mk so rf", "bi bg li cur mk rf ct so"),
            ("bg bi ct cur li mk so rf mb", "bi bg li cur mk rf ct so mb"),
        ] {
            let ids = |s: &str| s.split(' ').map(id).collect::<Vec<_>>();
            assert_eq!(load_order(ids(set)), ids(want), "{set}");
        }
    }
}
