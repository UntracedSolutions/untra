//! Сгенерированное содержимое в готовой раскладке: боксы и тексты `::marker`, `::before`,
//! `::after`, текст поля формы и запасной текст изображения. У бокса псевдоэлемента номера
//! элемента нет: в таблицах [`Layout`] он под своим номером с признаком [`PSEUDO`], наружу
//! ([`crate::PaintItem`]) идёт номер хозяина.

use untra_style::Pseudo;

use crate::{Layout, LayoutTree, TextGeom, top_layer};

/// Признак номера бокса псевдоэлемента: дальше — место в [`Layout::pseudos`]. Элементов столько
/// не бывает.
const PSEUDO: u32 = 1 << 31;

/// Чьё содержимое; порядок — порядок детей хозяина (Blink `Element::AttachLayoutTree`: `::marker`,
/// `::before`, дети, `::after`).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum Owner {
    /// Текст самого элемента: надпись поля, запасное содержимое изображения.
    Own,
    Marker,
    Before,
    After,
    /// Стоит у окна, а не у хозяина: в [`Layout::generated`] его нет, номер свой (`top_layer.rs`).
    Backdrop,
}

/// Место сгенерированного бокса или текста у хозяина.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) struct Part {
    pub owner: Owner,
    /// Бокс псевдоэлемента — раньше его содержимого (`content`).
    pub item: bool,
}

impl Part {
    pub const OWN: Part = Part { owner: Owner::Own, item: true };

    /// Бокс `pseudo` (`item` — его содержимое).
    pub fn of(pseudo: Pseudo, item: bool) -> Part {
        let owner = match pseudo {
            Pseudo::Marker => Owner::Marker,
            Pseudo::Before => Owner::Before,
            Pseudo::After => Owner::After,
            Pseudo::Backdrop => Owner::Backdrop,
            _ => Owner::Own,
        };
        Part { owner, item }
    }
}

impl Owner {
    pub fn pseudo(self) -> Option<Pseudo> {
        match self {
            Owner::Own => None,
            Owner::Marker => Some(Pseudo::Marker),
            Owner::Before => Some(Pseudo::Before),
            Owner::After => Some(Pseudo::After),
            Owner::Backdrop => Some(Pseudo::Backdrop),
        }
    }
}

/// Сгенерированное у элемента: текст или бокс под своим номером.
pub(crate) struct Generated {
    pub part: Part,
    pub what: What,
}

pub(crate) enum What {
    Text(Box<TextGeom>),
    Box(u32),
}

/// Бокс псевдоэлемента: хозяин и бокс, в котором он лежит (хозяин или бокс псевдоэлемента).
#[derive(Clone, Copy)]
pub(crate) struct PseudoRef {
    host: u32,
    parent: u32,
}

impl Layout {
    /// Место `part` — после уже добавленных с тем же `part`.
    fn insert_generated(&mut self, host: u32, part: Part, what: What) {
        let v = self.generated.entry(host).or_default();
        let at = v.partition_point(|g| g.part <= part);
        v.insert(at, Generated { part, what });
    }

    pub(crate) fn add_generated_text(&mut self, host: u32, part: Part, text: TextGeom) {
        self.insert_generated(host, part, What::Text(Box::new(text)));
    }

    /// Номер нового бокса псевдоэлемента.
    pub(crate) fn add_pseudo(&mut self, host: u32, part: Part) -> u32 {
        let parent = if part.item { self.pseudo_box_of(host, part.owner) } else { None };
        let id = PSEUDO | self.pseudos.len() as u32;
        self.pseudos.push(PseudoRef { host, parent: parent.unwrap_or(host) });
        self.insert_generated(host, part, What::Box(id));
        id
    }

    /// Бокс псевдоэлемента `owner` хозяина (нет — у `display: contents`).
    fn pseudo_box_of(&self, host: u32, owner: Owner) -> Option<u32> {
        self.generated.get(&host)?.iter().find_map(|g| match g.what {
            What::Box(id) if g.part == (Part { owner, item: false }) => Some(id),
            _ => None,
        })
    }

    fn pseudo_ref(&self, el: u32) -> Option<PseudoRef> {
        (el & PSEUDO != 0).then(|| self.pseudos[(el & !PSEUDO) as usize])
    }

    /// Элемент бокса `el`: у бокса псевдоэлемента — хозяин.
    pub(crate) fn host(&self, el: u32) -> u32 {
        self.pseudo_ref(el).map_or_else(|| top_layer::host(el), |p| p.host)
    }

    pub(crate) fn is_pseudo(el: u32) -> bool {
        el & PSEUDO != 0
    }

    /// Родитель в плоском дереве, у верхнего слоя — окно (`None`); у бокса псевдоэлемента — бокс, в
    /// котором он лежит.
    pub(crate) fn up<T: LayoutTree>(&self, tree: &T, el: u32) -> Option<u32> {
        match self.pseudo_ref(el) {
            Some(p) => Some(p.parent),
            None => top_layer::parent(tree, el),
        }
    }

    /// Предки `el`, ближайший первым.
    pub(crate) fn ancestors<T: LayoutTree>(&self, tree: &T, el: u32) -> impl Iterator<Item = u32> {
        std::iter::successors(self.up(tree, el), |&p| self.up(tree, p))
    }

    /// Сгенерированные дети `el` — хозяина или бокса псевдоэлемента: место в списке хозяина и само.
    pub(crate) fn generated_kids(&self, el: u32) -> impl Iterator<Item = (u32, usize, &Generated)> {
        let host = self.host(el);
        // `::backdrop` пуст: сгенерированное хозяина — в боксе хозяина.
        let made = self.generated.get(&host).filter(|_| !top_layer::is_backdrop(el));
        let list = made.map_or(&[][..], |v| v);
        let own = list.iter().find(|g| matches!(g.what, What::Box(id) if id == el)).map(|g| g.part);
        list.iter().enumerate().filter_map(move |(i, g)| {
            let mine = match own {
                Some(Part { owner, item: false }) => g.part.item && g.part.owner == owner,
                Some(_) => false,
                None => !g.part.item || self.pseudo_box_of(host, g.part.owner).is_none(),
            };
            mine.then_some((host, i, g))
        })
    }

    /// Сгенерированные тексты элемента.
    pub(crate) fn generated_texts(&self, el: u32) -> impl Iterator<Item = &TextGeom> {
        self.generated.get(&el).into_iter().flatten().filter_map(|g| match &g.what {
            What::Text(t) => Some(&**t),
            What::Box(_) => None,
        })
    }
}
