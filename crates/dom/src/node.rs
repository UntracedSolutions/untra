//! Узел DOM: интрузивное дерево сильных ссылок (родитель, дети, соседи).
//!
//! Размер узла (cppgc): общие поля — только то, что нужно каждому узлу; редкое
//! (слушатели, кэши коллекций, узлы `Attr`) лежит в
//! отдельном GC-объекте [`NodeRare`], который создаётся по требованию (как
//! `ElementRareData` Blink). Узел `Attr` — тоже `Node`: его `parent` — владелец
//! (`ownerElement`), а `parentNode` у него `null` (см. [`Node::parent`]).

use crate::attr_list::AttrList;
use crate::collections::{DomImplementation, DomTokenList, NamedNodeMap, NodeList};
use crate::events::{self, Listeners, Target};
use crate::rendering::decided::Edit;
use crate::{Dom, Window};
use html5ever::{LocalName, Namespace, QualName, ns};
use untra_bindings::{
    AddEventListenerOptionsOrBoolean, BooleanOrEventListenerOptions, DocumentReadyState,
    EventTargetMethods, GetRootNodeOptions, NodeMethods,
};
use untra_js::{
    Error, Fallible, Gc, GcCell, JsObject, Member, MemberVec, Scope, Trace, Wrappable, WrapperSlot,
};

/// Неизменяемая часть узла.
#[derive(Debug)]
pub enum NodeKind {
    /// Документ; вид — DOM «content type» и «HTML document» (`createDocument` — XML).
    Document { ty: DocType },
    /// Идентификаторы (`publicId`, `systemId`) лежат в `data` как `public\0system`.
    Doctype { name: String },
    /// `parser_line` — строка документа (с 1) конца открывающего тега от
    /// разборщика, 0 — не от разборщика (поле варианта: размер узла тот же).
    /// `unknown` — элемент, чей создатель пользовательского элемента не удался (Blink
    /// `CreateFailedElement`: интерфейс `HTMLUnknownElement`).
    Element { name: QualName, parser_line: u32, unknown: bool },
    Text,
    /// DOM `CDATASection`: «Text node», но не «exclusive Text node».
    CData,
    Comment,
    /// DOM `ProcessingInstruction` (`target` неизменяем, данные — в `data`).
    Pi { target: String },
    Fragment,
    /// Узел атрибута; значение — у владельца (`ownerElement`), у бесхозного — в `data`.
    Attr { name: QualName },
}

/// DOM «content type» документа; `Html` — «HTML document», `Xhtml`/`Svg`/`Xml` —
/// XML-документы `createDocument` (тип — по пространству имён корня), `Plain` —
/// `new Document()` (интерфейс `Document`, тип `application/xml`, не HTML).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DocType {
    Html,
    Xhtml,
    Svg,
    Xml,
    Plain,
}

impl DocType {
    pub(crate) fn content_type(self) -> &'static str {
        match self {
            DocType::Html => "text/html",
            DocType::Xhtml => "application/xhtml+xml",
            DocType::Svg => "image/svg+xml",
            DocType::Xml | DocType::Plain => "application/xml",
        }
    }
}

/// Атрибут элемента.
#[derive(Trace, Clone)]
pub struct Attr {
    #[no_trace]
    pub name: QualName,
    pub value: String,
}

/// Редкие данные узла (создаются по требованию).
#[derive(Trace)]
pub struct NodeRare {
    pub(crate) listeners: Listeners,
    pub(crate) child_nodes: Member<NodeList>,
    /// `labels` элемента формы (Blink `LabelsNodeList`, один на элемент).
    pub(crate) labels: Member<NodeList>,
    pub(crate) named_attrs: Member<NamedNodeMap>,
    pub(crate) class_list: Member<DomTokenList>,
    /// Прочие `DOMTokenList` элемента: `relList`, `sizes`, `blocking`, `sandbox`, `part`, …
    pub(crate) token_lists: MemberVec<DomTokenList>,
    pub(crate) dataset: Member<crate::dataset::DomStringMap>,
    /// `ElementCSSInlineStyle.style` (`[SameObject]`).
    pub(crate) inline_style: Member<crate::cssom::CssStyleDeclaration>,
    /// `sheet` (`link`/`style`) и `styleSheets` документа (`cssom_sheets`).
    pub(crate) cssom_sheet: Member<crate::cssom_sheets::CssStyleSheet>,
    pub(crate) style_sheets: Member<crate::cssom_sheets::StyleSheetList>,
    /// `adoptedStyleSheets` корня дерева (документ, теневой корень; `cssom_sheets`).
    pub(crate) adopted: MemberVec<crate::cssom_sheets::CssStyleSheet>,
    /// `SVGElement.className` (`SVGAnimatedString`, один на элемент).
    pub(crate) svg_class_name: Member<crate::svg_element::SvgAnimatedString>,
    pub(crate) implementation: Member<DomImplementation>,
    /// `featurePolicy` документа или `iframe`.
    pub(crate) feature_policy: Member<crate::feature_policy::FeaturePolicy>,
    /// Созданные узлы `Attr` элемента (тождество `getAttributeNode`).
    pub(crate) attr_nodes: MemberVec<Node>,
    /// Явно заданные элементы отражённых атрибутов (`attr_elements.rs`).
    pub(crate) attr_elements: MemberVec<crate::attr_elements::Explicit>,
    /// Кэш живых коллекций корня (`getElementsBy…`, `children`): слабые ячейки и
    /// индекс «вид → номер ячейки» с чисткой (как у Chrome, коллекции не удерживаются).
    pub(crate) collections: MemberVec<crate::collections::CollSlot>,
    #[no_trace]
    pub(crate) coll_index: GcCell<crate::collections::CollIndex>,
    /// Версии списков элементов с корнем в этом узле.
    #[no_trace]
    pub(crate) list_versions: GcCell<ListVersions>,
    /// `designMode`, объявление XML и `xmlStandalone` документа (`small_members.rs`).
    #[no_trace]
    pub(crate) doc_state: GcCell<crate::small_members::DocState>,
    /// Адрес `<base>` документа (`base_element.rs`).
    #[no_trace]
    pub(crate) base_url: GcCell<crate::base_element::BaseElementUrl>,
    /// Цвета ссылок документа (`link_colors.rs`).
    #[no_trace]
    pub(crate) link_colors: GcCell<Option<Box<untra_style::LinkColors>>>,
    /// Элемент в фокусе (только у документа).
    pub(crate) focused: Member<Node>,
    /// Элемент под указателем мыши (только у документа; Blink
    /// `MouseEventManager::element_under_mouse_`).
    pub(crate) hovered: Member<Node>,
    /// Цель последнего `mousedown` (только у документа; Blink `mousedown_element_`).
    pub(crate) mouse_down: Member<Node>,
    /// Состояние указателя мыши документа (`pointer.rs`).
    #[no_trace]
    pub(crate) pointer: GcCell<crate::pointer::PointerState>,
    /// Элемент, активированный пробелом (только у документа; Blink `SetActive(true)` в
    /// `HandleKeyboardActivation`): по отпусканию пробела на нём — щелчок (`keyboard.rs`).
    pub(crate) key_active: Member<Node>,
    /// Цель `:target` (только у документа; Blink `Document::css_target_`).
    pub(crate) css_target: Member<Node>,
    /// `document.currentScript` (только у документа).
    pub(crate) current_script: Member<Node>,
    /// Кэш `getElementsByName` документа.
    pub(crate) lists: MemberVec<crate::collections::ListSlot>,
    #[no_trace]
    pub(crate) list_index: GcCell<crate::collections::ListIndex>,
    /// Живые `NodeIterator` документа (слабые ячейки).
    pub(crate) iterators: MemberVec<crate::traverse::IterSlot>,
    /// Верхний слой: список документа и состояние элемента в нём (`top_layer.rs`).
    pub(crate) top_layer: Member<crate::top_layer::Data>,
    /// Живые `Range` документа (слабые ячейки).
    pub(crate) ranges: MemberVec<crate::range::RangeSlot>,
    /// Последние в фокусе кнопки радиогрупп документа (слабые ячейки, по одной на группу).
    pub(crate) radio_focus: MemberVec<crate::radio_group::LastFocused>,
    /// Контексты WebGL холстов документа (слабые ячейки; уничтожаются с документом).
    pub(crate) webgl_contexts: MemberVec<crate::webgl::GlSlot>,
    /// Объект `Selection` документа (Blink `TreeScope::GetSelection`, создаётся по требованию).
    pub(crate) selection: Member<crate::selection::Selection>,
    /// Регистрации `MutationObserver` на узле (в том числе транзитные).
    pub(crate) observers: MemberVec<crate::mutation::Registration>,
    /// `HTMLElement.nonce`, записанный свойством (атрибут при этом не меняется).
    #[no_trace]
    pub(crate) nonce: GcCell<Option<String>>,
    /// HTML «template contents» элемента `template` (фрагмент; создаётся по требованию).
    pub(crate) template_content: Member<Node>,
    /// HTML «associated inert template document» документа.
    pub(crate) template_doc: Member<Node>,
    /// HTML «click in progress flag» элемента.
    #[no_trace]
    pub(crate) click_in_progress: GcCell<bool>,
    /// Blink `HTMLLabelElement::processing_click_`: `label` щёлкает свой элемент управления.
    #[no_trace]
    pub(crate) label_processing_click: GcCell<bool>,
    /// Состояние элемента формы (`forms.rs`): значение, «проверенность», выделение.
    #[no_trace]
    pub(crate) form: GcCell<crate::forms::FormState>,
    /// `validity` элемента формы (один объект на элемент).
    pub(crate) validity: Member<crate::validity::ValidityState>,
    /// Таблица узлов разборщика `document.open` документа без окна: разборщиком
    /// владеет документ (ADR 034).
    pub(crate) parser: Member<crate::parser::ParserNodes>,
    /// HTML «content navigable» элемента `iframe`: окно его кадра (ADR 036).
    pub(crate) content_window: Member<Window>,
    /// URL документа без окна, снятый при создании (Blink `DocumentInit::WithURL`): у документа
    /// `DOMParser` — URL окна-создателя.
    #[no_trace]
    pub(crate) doc_url: GcCell<Option<String>>,
    /// Карта `id` документа или теневого корня (Blink `TreeScope::elements_by_id_`).
    pub(crate) id_map: Member<crate::id_map::IdMap>,
    /// MIME-тип документа без окна (Blink `Document::SetMimeType`): у документа `DOMParser` —
    /// тип аргумента `parseFromString`.
    #[no_trace]
    pub(crate) mime: GcCell<Option<String>>,
    /// Атрибуты `ProcessingInstruction` (`pi.rs`); `None` — не разобраны из данных.
    #[no_trace]
    pub(crate) pi_attrs: GcCell<Option<Vec<(String, String)>>>,
    /// Кодировка документа без окна (Blink `Document::encoding_`): у клона — исходного
    /// (`CloneDataFromDocument`), у документа, с которого окно ушло навигацией, — прежняя.
    #[no_trace]
    pub(crate) encoding: GcCell<Option<&'static encoding_rs::Encoding>>,
    /// Стили документа (`style.rs`): таблица `Styles`, данные элементов и таблицы `<style>`;
    /// заводятся первым запросом вычисленного стиля.
    #[no_trace]
    pub(crate) styles: GcCell<Option<Box<crate::style::DocStyles>>>,
    /// Регистрации `CSS.registerProperty` документа (Blink `Document::GetPropertyRegistry`).
    #[no_trace]
    pub(crate) registered: GcCell<crate::style::Registered>,
    /// Элементы документа по плотному индексу стилей (порядок дерева на версии `styles`).
    pub(crate) style_elements: MemberVec<Node>,
    /// Прокрученные элементы документа вне плоского дерева (`style.rs`): смещение ждёт возвращения
    /// (Blink `Element::SavedLayerScrollOffset`).
    pub(crate) scrolled_aside: crate::node_offsets::NodeOffsets,
    /// Место узла в списках [`crate::node_offsets::NodeOffsets`].
    #[no_trace]
    pub(crate) offset_places: GcCell<crate::node_offsets::Places>,
    /// Загрузчик изображения `img` (`subresources.rs`).
    #[no_trace]
    pub(crate) image: GcCell<crate::subresources::ImageState>,
    /// Номер обработки `link rel=modulepreload` (`modulepreload.rs`): прежние ожидания отменены.
    #[no_trace]
    pub(crate) module_preload: GcCell<u32>,
    /// Состояние медиа-элемента `audio`/`video` (`media.rs`).
    #[no_trace]
    pub(crate) media: GcCell<crate::media::MediaState>,
    /// `HTMLMediaElement.error`.
    pub(crate) media_error: Member<crate::media::MediaError>,
    /// Подключённый `MediaSource` (Blink `media_source_attachment_`).
    pub(crate) media_source: Member<crate::MediaSource>,
    /// Промисы `HTMLMediaElement.play()`.
    pub(crate) play_promises: crate::media::PlayPromises,
    /// `HTMLMediaElement.textTracks` (`text_track.rs`).
    pub(crate) text_tracks: Member<crate::text_track::TextTrackList>,
    /// `HTMLTrackElement.track` (`text_track.rs`).
    pub(crate) track: Member<crate::text_track::TextTrack>,
    /// Наблюдения размеров и пересечений элемента (`rendering.rs`).
    pub(crate) layout_observers: Member<crate::rendering::ElementObservers>,
    /// Теневой корень элемента или хозяин корня (`shadow.rs`).
    pub(crate) shadow_links: Member<crate::shadow::ShadowLinks>,
    /// Флаги `script` (`script.rs`).
    #[no_trace]
    pub(crate) script: GcCell<u8>,
    /// HTML «parser document» `script` (`script.rs`).
    pub(crate) parser_document: Member<Node>,
    /// Контекст 2D `canvas` (`canvas.rs`, HTML «context mode» `2d`).
    pub(crate) canvas_context: Member<crate::canvas::Context2D>,
    /// Контекст `bitmaprenderer` `canvas` (`bitmap.rs`; режим контекста исключает `2d`).
    pub(crate) bitmap_context: Member<crate::bitmap::Renderer>,
    /// Контекст WebGL `canvas` (`webgl/mod.rs`; режим контекста `webgl`/`webgl2`).
    pub(crate) webgl_context: Member<crate::webgl::GlObject>,
    /// Контекст WebGPU `HTMLCanvasElement` (`getContext('webgpu')`).
    pub(crate) webgpu_context: Member<crate::webgpu_canvas::GpuCanvasContext>,
    /// Пользовательский элемент (`custom_elements.rs`): состояние, определение, `is`, реакции.
    pub(crate) custom: Member<crate::custom_elements::CeData>,
    /// Состояние `select` для ввода пользователя (`select_type.rs`, Blink `SelectType`).
    pub(crate) select_type: Member<crate::select_type::SelectState>,
    /// Бегунок `input type=range` протягивают (`range_input.rs`, Blink `SliderThumbElement::in_drag_mode_`).
    #[no_trace]
    pub(crate) range_drag: GcCell<bool>,
    /// Поля даты и времени `input` (`date_edit.rs`, Blink `DateTimeEditElement`).
    #[no_trace]
    pub(crate) date_edit: GcCell<Option<Box<crate::date_edit::DateEdit>>>,
    /// Стек отмены правок документа (`undo.rs`, Blink `UndoStack`).
    pub(crate) undo: Member<crate::undo::UndoStack>,
    /// Список файлов `input type=file` (`file_list.rs`, Blink `FileInputType::file_list_`).
    pub(crate) files: Member<crate::file_list::FileList>,
    /// Переходы документа (`view_transition.rs`, Blink `ViewTransitionSupplement`).
    pub(crate) view_transitions: Member<crate::view_transition::Supplement>,
    /// Анимации документа (`animation/timeline.rs`, Blink `DocumentAnimations`).
    pub(crate) animations: Member<crate::animation::timeline::DocAnimations>,
    /// Действующие эффекты элемента (`animation/effect.rs`, Blink `ElementAnimations`).
    pub(crate) effects: Member<crate::animation::effect::EffectStack>,
}

impl NodeRare {
    pub(crate) fn set_current_script(&self, scope: &mut Scope<'_, '_>, el: Option<Gc<'_, Node>>) {
        self.current_script.set(scope, el);
    }
}

/// Узел дерева. Все рёбра сильные: живая обёртка любого узла держит всё дерево.
#[derive(Trace)]
pub struct Node {
    wrapper: WrapperSlot,
    #[no_trace]
    pub(crate) kind: NodeKind,
    data: GcCell<String>,
    attrs: GcCell<AttrList>,
    pub(crate) parent: Member<Node>,
    pub(crate) first_child: Member<Node>,
    pub(crate) last_child: Member<Node>,
    pub(crate) prev_sibling: Member<Node>,
    pub(crate) next_sibling: Member<Node>,
    /// `ownerDocument` (у документа пусто).
    owner: Member<Node>,
    rare: Member<NodeRare>,
    /// Только у документа. Окно документа (Blink `Document::dom_window_`): у документа с
    /// окном — оно, снимается закрытием кадра. У документа без окна (`createHTMLDocument`,
    /// `DOMParser`, `new Document()`) — окно-создатель (Blink `ExecutionContext`); отличается
    /// тем, что его документ — другой. У прочих узлов пусто. Занимает выравнивание узла.
    pub(crate) window: Member<Window>,
    /// Плотный индекс стилей элемента (`style.rs`); верен, только если `style_elements`
    /// документа по этому индексу — сам узел.
    #[no_trace]
    pub(crate) style_index: GcCell<u32>,
    /// Признаки теневого корня (`shadow.rs`; 0 — не он).
    #[no_trace]
    pub(crate) shadow: u8,
    /// У документа — разбор декларативных теневых корней (`parser.rs`, Blink
    /// `DeclarativeShadowRootAllowState`): 0 — не задано, 1 — да, 2 — нет. У `input` — 1, когда внутренняя
    /// тень создана ([`crate::forms::create_shadow`]). Занимает выравнивание узла.
    #[no_trace]
    pub(crate) own_mark: GcCell<u8>,
    /// Последний проход стилей документа ([`crate::style::style_images`]) видел элемент вне `display: none`
    /// и таких предков; до прохода — нет. Занимает выравнивание узла.
    #[no_trace]
    pub(crate) displayed: GcCell<bool>,
    /// Корень дерева ведёт карту `id` (`id_map.rs`); у корня с картой и элементов под ним.
    /// Занимает выравнивание узла.
    #[no_trace]
    pub(crate) in_id_map: GcCell<bool>,
}

impl Wrappable for Node {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        match &self.kind {
            // DOM `createDocument` — `XMLDocument` (Blink: интерфейс по виду документа).
            NodeKind::Document { ty: DocType::Html } => "HTMLDocument",
            // Blink `Document::Create` (конструктор `Document`) — не `XMLDocument`.
            NodeKind::Document { ty: DocType::Plain } => "Document",
            NodeKind::Document { .. } => "XMLDocument",
            NodeKind::Element { unknown: true, name, .. } if name.ns == ns!(html) => untra_bindings::HTML_FALLBACK_INTERFACE,
            NodeKind::Element { name, .. } if name.ns == ns!(html) => html_interface(&name.local),
            // SVG и MathML — таблицы тегов генератора (ADR 028).
            NodeKind::Element { name, .. } if name.ns == ns!(svg) => untra_bindings::svg_element_interface(&name.local),
            NodeKind::Element { name, .. } if name.ns == ns!(mathml) => {
                untra_bindings::mathml_element_interface(&name.local)
            }
            NodeKind::Element { .. } => "Element",
            NodeKind::Text => "Text",
            NodeKind::CData => "CDATASection",
            NodeKind::Comment => "Comment",
            NodeKind::Pi { .. } => "ProcessingInstruction",
            NodeKind::Doctype { .. } => "DocumentType",
            NodeKind::Fragment if self.shadow != 0 => "ShadowRoot",
            NodeKind::Fragment => "DocumentFragment",
            NodeKind::Attr { .. } => "Attr",
        }
    }
}

/// HTML «element interface» для пространства имён HTML (ADR 028): тег фабрики Blink
/// (`html_tag_names.json5`, признак тега включён) — его интерфейс; иначе допустимое
/// имя пользовательского элемента — `HTMLElement`, прочее — `HTMLUnknownElement`.
pub(crate) fn html_interface(local: &str) -> &'static str {
    untra_bindings::html_element_interface(local).unwrap_or(if is_valid_custom_element_name(local) {
        "HTMLElement"
    } else {
        untra_bindings::HTML_FALLBACK_INTERFACE
    })
}

/// HTML «valid custom element name» (редакция с «valid element local name», как
/// Chrome 157: `a-$`, `a-;` допустимы): первая — строчная ASCII, есть `-`, нет
/// прописных ASCII, нет пробельных ASCII, NULL, `/`, `>`, имя не зарезервировано.
pub(crate) fn is_valid_custom_element_name(name: &str) -> bool {
    const RESERVED: [&str; 8] = [
        "annotation-xml", "color-profile", "font-face", "font-face-src", "font-face-uri",
        "font-face-format", "font-face-name", "missing-glyph",
    ];
    name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && name.contains('-')
        && !name.bytes().any(|b| b.is_ascii_uppercase() || matches!(b, b'\t' | b'\n' | b'\x0c' | b'\r' | b' ' | 0 | b'/' | b'>'))
        && !RESERVED.contains(&name)
}

/// HTML «update the current document readiness»: то же значение — ничего,
/// иначе новое значение и `readystatechange` на документе.
pub(crate) fn set_ready<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, ready: DocumentReadyState) {
    if doc.ready(cx) == ready {
        return;
    }
    // Флаги документа лежат в его `data` (у документа он свободен): ничего не растёт.
    let (q, key) = (doc.quirks(cx), doc.parse_key(cx));
    doc.set_data(cx, doc_flags(ready, q, key));
    if let Some(w) = doc.window.get(cx) {
        crate::navigation_timing::on_ready_state(cx, &w, ready);
    }
    events::fire(cx, Target::Node(doc), "readystatechange", false);
}

/// Режим документа (DOM «mode»): `no-quirks`, `limited-quirks`, `quirks`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Quirks {
    No,
    Limited,
    Full,
}

/// Строка флагов документа (`data` узла `Document`): готовность, режим и номер
/// состояния разбора в реестре `parser.rs` (0 — нет, не пишется).
fn doc_flags(ready: DocumentReadyState, q: Quirks, key: u64) -> String {
    let r = match ready {
        DocumentReadyState::Loading => 'l',
        DocumentReadyState::Interactive => 'i',
        DocumentReadyState::Complete => 'c',
    };
    let m = match q {
        Quirks::No => 'n',
        Quirks::Limited => 'l',
        Quirks::Full => 'q',
    };
    if key == 0 { format!("{r}{m}") } else { format!("{r}{m}{key}") }
}

/// DOM «default passive value»: узел — корневой элемент или `body` своего документа.
pub(crate) fn is_root_or_body<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
    if !n.is_element() {
        return false;
    }
    let root = root_of(cx, n);
    if !root.is_document() {
        return false;
    }
    let is = |x: Option<Gc<'s, Node>>| x.is_some_and(|x| Gc::ptr_eq(x, n));
    is(crate::document::document_element(cx, root))
        || is(<Node as untra_bindings::DocumentMethods<Dom>>::body(root, cx))
}

/// URL документа без навигации.
pub(crate) const ABOUT_BLANK: &str = "about:blank";

/// Окно текущего контекста (HTML «relevant global object»).
pub(crate) fn current_window<'s>(cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Window>> {
    untra_js::current_global(cx).and_then(|g| g.downcast::<Window>())
}

/// Окно, чей документ — `doc` (HTML «browsing context» документа): прямая ссылка документа,
/// не зависящая от текущего контекста.
pub(crate) fn window_of<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Gc<'s, Window>> {
    doc.window.get(cx).filter(|w| Gc::ptr_eq(w.document(cx), doc))
}

/// Запоминает у документа без окна окно-создателя (контекст исполнения документа).
pub(crate) fn set_creator_window<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, window: Option<Gc<'s, Window>>) {
    if window_of(cx, doc).is_none() {
        doc.window.set(cx, window);
    }
}

/// URL документа без окна, заданный при создании (`DOMParser`).
pub(crate) fn document_own_url<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<String> {
    doc.rare(cx)?.doc_url.with(cx, |u| u.clone())
}

/// Окно, в чьём контексте исполнения живёт документ: своё, иначе окно-создатель.
pub(crate) fn execution_window<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Gc<'s, Window>> {
    doc.window.get(cx)
}

pub(crate) fn dom_err(name: &'static str, msg: impl Into<String>) -> Error {
    Error::Dom {
        name,
        message: msg.into(),
    }
}

pub(crate) fn hierarchy(msg: &str) -> Error {
    dom_err("HierarchyRequestError", msg)
}

/// Квалифицированное имя `prefix:local`.
pub(crate) fn qname(n: &QualName) -> String {
    match &n.prefix {
        Some(p) => format!("{p}:{}", n.local),
        None => n.local.to_string(),
    }
}

/// Имена атрибутов совпадают по пространству и локальному имени (префикс не важен).
pub(crate) fn same_name(a: &QualName, b: &QualName) -> bool {
    a.ns == b.ns && a.local == b.local
}

pub(crate) fn plain_name(local: &str) -> QualName {
    QualName::new(None, ns!(), LocalName::from(local))
}

pub(crate) fn ns_atom(uri: Option<&str>) -> Namespace {
    match uri {
        None | Some("") => ns!(),
        Some(u) => Namespace::from(u),
    }
}

impl Node {
    pub fn new<'s>(scope: &mut Scope<'s, '_>, kind: NodeKind) -> Gc<'s, Node> {
        Self::create(scope, kind, 0)
    }

    /// Теневой корень с признаками `shadow.rs`.
    pub(crate) fn new_shadow_root<'s>(scope: &mut Scope<'s, '_>, doc: Option<Gc<'s, Node>>, shadow: u8) -> Gc<'s, Node> {
        let n = Self::create(scope, NodeKind::Fragment, shadow);
        n.owner.set(scope, doc);
        n
    }

    fn create<'s>(scope: &mut Scope<'s, '_>, kind: NodeKind, shadow: u8) -> Gc<'s, Node> {
        if let NodeKind::Element { name, .. } = &kind
            && name.local == html5ever::local_name!("iframe")
            && name.ns == ns!(html)
        {
            crate::frames::saw_iframe();
        }
        if let NodeKind::Element { name, .. } = &kind
            && name.local == html5ever::local_name!("base")
            && name.ns == ns!(html)
        {
            crate::base_element::saw_base();
        }
        if let NodeKind::Element { name, .. } = &kind
            && (name.ns == ns!(html) || name.ns == ns!(svg) && &*name.local == "style")
        {
            crate::subresources::element_created_name(&name.local);
            crate::modulepreload::element_created_name(&name.local);
        }
        if let NodeKind::Element { name, .. } = &kind {
            crate::script::element_created_name(name);
        }
        Gc::new(
            scope,
            Node {
                wrapper: WrapperSlot::new(),
                kind,
                data: GcCell::new(String::new()),
                attrs: GcCell::new(AttrList::default()),
                parent: Member::empty(),
                first_child: Member::empty(),
                last_child: Member::empty(),
                prev_sibling: Member::empty(),
                next_sibling: Member::empty(),
                owner: Member::empty(),
                rare: Member::empty(),
                window: Member::empty(),
                style_index: GcCell::new(0),
                shadow,
                own_mark: GcCell::new(0),
                displayed: GcCell::new(false),
                in_id_map: GcCell::new(false),
            },
        )
    }

    /// Узел документа `doc`.
    pub(crate) fn new_in<'s>(
        scope: &mut Scope<'s, '_>,
        doc: Option<Gc<'s, Node>>,
        kind: NodeKind,
    ) -> Gc<'s, Node> {
        let n = Node::new(scope, kind);
        if let Some(d) = doc {
            n.owner.set(scope, Some(d));
        }
        n
    }

    pub fn new_text<'s>(scope: &mut Scope<'s, '_>, data: String) -> Gc<'s, Node> {
        let n = Node::new(scope, NodeKind::Text);
        n.data.set(scope, data);
        n
    }

    pub fn new_element<'s>(
        scope: &mut Scope<'s, '_>,
        name: QualName,
        attrs: Vec<Attr>,
    ) -> Gc<'s, Node> {
        Self::new_parsed_element(scope, name, attrs, 0)
    }

    /// Blink `CustomElement::CreateFailedElement`: `HTMLUnknownElement`.
    pub(crate) fn new_failed_element<'s>(scope: &mut Scope<'s, '_>, name: QualName) -> Gc<'s, Node> {
        Node::new(scope, NodeKind::Element { name, parser_line: 0, unknown: true })
    }

    /// Элемент от разборщика: `parser_line` — строка документа (с 1) конца
    /// открывающего тега (см. [`Node::parser_line`]).
    pub(crate) fn new_parsed_element<'s>(
        scope: &mut Scope<'s, '_>,
        name: QualName,
        attrs: Vec<Attr>,
        parser_line: u32,
    ) -> Gc<'s, Node> {
        crate::html_dialog::element_created(&name);
        let n = Node::new(scope, NodeKind::Element { name, parser_line, unknown: false });
        n.attrs.set(scope, attrs.into());
        n
    }

    /// Строка документа (с 1), на которой разборщик закончил открывающий тег
    /// элемента; у `script` с неё начинается текст скрипта (Chrome
    /// `ScriptLoader` start position). 0 — элемент не от разборщика.
    pub(crate) fn parser_line(&self) -> u32 {
        match self.kind {
            NodeKind::Element { parser_line, .. } => parser_line,
            _ => 0,
        }
    }

    pub fn kind(&self) -> &NodeKind {
        &self.kind
    }

    pub fn is_document(&self) -> bool {
        matches!(self.kind, NodeKind::Document { .. })
    }

    /// Вид документа (у не-документа — `Html`).
    pub(crate) fn doc_type(&self) -> DocType {
        match self.kind {
            NodeKind::Document { ty } => ty,
            _ => DocType::Html,
        }
    }

    pub fn is_element(&self) -> bool {
        matches!(self.kind, NodeKind::Element { .. })
    }

    /// Элемент в пространстве HTML.
    pub(crate) fn is_html_element_any_ns(&self) -> bool {
        self.qual_name().is_some_and(|q| q.ns == ns!(html))
    }

    pub(crate) fn is_attr(&self) -> bool {
        matches!(self.kind, NodeKind::Attr { .. })
    }

    /// DOM «Text node»: `Text` и `CDATASection` (Blink `IsTextNode`).
    pub(crate) fn is_text(&self) -> bool {
        matches!(self.kind, NodeKind::Text | NodeKind::CData)
    }

    /// DOM «CharacterData»: Text, CDATASection, Comment, ProcessingInstruction.
    pub(crate) fn is_char_data(&self) -> bool {
        matches!(self.kind, NodeKind::Text | NodeKind::CData | NodeKind::Comment | NodeKind::Pi { .. })
    }

    pub fn is_html_element(&self, local: &str) -> bool {
        matches!(&self.kind, NodeKind::Element { name, .. } if name.ns == ns!(html) && &*name.local == local)
    }

    pub fn qual_name(&self) -> Option<&QualName> {
        match &self.kind {
            NodeKind::Element { name, .. } => Some(name),
            _ => None,
        }
    }

    // --- атрибуты ---

    pub fn attribute(&self, scope: &mut Scope<'_, '_>, local: &str) -> Option<String> {
        self.attrs.with(scope, |a| {
            a.iter()
                .find(|x| x.name.ns == ns!() && &*x.name.local == local)
                .map(|x| x.value.clone())
        })
    }

    /// Значение атрибута без копирования строки: `f` получает `None`, если атрибута нет.
    pub(crate) fn with_attribute<R>(&self, scope: &mut Scope<'_, '_>, local: &str, f: impl FnOnce(Option<&str>) -> R) -> R {
        self.attrs.with(scope, |a| {
            f(a.iter().find(|x| x.name.ns == ns!() && &*x.name.local == local).map(|x| x.value.as_str()))
        })
    }

    /// Добавляет атрибуты, которых нет; возврат — имена добавленных.
    pub(crate) fn add_attrs_if_missing(&self, scope: &mut Scope<'_, '_>, new: Vec<Attr>) -> Option<(Vec<QualName>, Edit)> {
        let added = self.attrs.with(scope, |a| {
            let mut added = Vec::new();
            for n in new {
                if !a.iter().any(|x| same_name(&x.name, &n.name)) {
                    added.push(n.name.clone());
                    a.push(n);
                }
            }
            added
        });
        if added.is_empty() {
            return None;
        }
        crate::collections::form_names::invalidate();
        crate::id_map::attrs_added(scope, self, &added);
        let edit = self.bump(scope, TreeBump::Attr);
        Some((added, edit))
    }

    /// Сдвиг версии дерева мутацией этого узла (подключённость — по родителю: корнем без
    /// родителя бывает только документ, фрагмент или отсоединённый узел).
    fn bump(&self, scope: &mut Scope<'_, '_>, why: TreeBump) -> Edit {
        let parent = self.parent(scope);
        // Имя атрибута здесь неизвестно: среди добавленных мог быть любой.
        if let (Some(p), TreeBump::Attr) = (parent, why) {
            bump_lists(scope, p, |v| {
                v.class = v.class.wrapping_add(1);
                v.name = v.name.wrapping_add(1);
                v.href = v.href.wrapping_add(1);
            });
        }
        if let (Some(p), TreeBump::Data | TreeBump::DataSame) = (parent, why) {
            crate::cssom_sheets::source_changed(scope, p);
        }
        let connected = match parent {
            Some(p) => connected_for_style(scope, p),
            None => self.is_document(),
        };
        // Данные ребёнка документа (комментарий, инструкция) и флаги самого документа (готовность;
        // смену режима причуд ловит `style::DocStyles::sync`) стилей не меняют.
        if why == TreeBump::Data && parent.map_or(self.is_document(), |p| p.is_document()) {
            return bumped(why, connected, true);
        }
        // Данные текста элемента — точечная инвалидация родителя (`:empty`), прочее — полная.
        let dirt = parent.filter(|p| why == TreeBump::Data && p.is_element()).map(|p| (p, StyleDirt::Data));
        bumped_with(scope, why, connected, dirt)
    }

    /// Доступ к атрибутам; изменение списка сбрасывает его фильтр имён и классов ([`AttrList`]).
    pub(crate) fn with_attrs<R>(
        &self,
        scope: &mut Scope<'_, '_>,
        f: impl FnOnce(&mut AttrList) -> R,
    ) -> R {
        self.attrs.with(scope, f)
    }

    // --- данные ---

    pub fn data(&self, scope: &mut Scope<'_, '_>) -> String {
        self.data.get(scope)
    }

    pub(crate) fn set_data(&self, scope: &mut Scope<'_, '_>, s: String) {
        let same = self.data.with(scope, |d| *d == s);
        let edit = self.bump(scope, if same { TreeBump::DataSame } else { TreeBump::Data });
        self.data_changed(scope, edit);
        self.data.set(scope, s);
    }

    pub(crate) fn push_data(&self, scope: &mut Scope<'_, '_>, s: &str) {
        let edit = self.bump(scope, TreeBump::Data);
        self.data_changed(scope, edit);
        self.data.with(scope, |d| d.push_str(s));
    }

    fn data_changed(&self, scope: &mut Scope<'_, '_>, edit: Edit) {
        if self.is_text()
            && let Some(p) = self.parent(scope)
        {
            crate::rendering::text_changed(scope, p, edit);
        } else {
            edit.silent("у комментария, инструкции и текста вне дерева нет ни стиля, ни бокса");
        }
    }

    // --- редкие данные ---

    pub(crate) fn rare<'s>(&self, scope: &mut Scope<'s, '_>) -> Option<Gc<'s, NodeRare>> {
        self.rare.get(scope)
    }

    pub(crate) fn ensure_rare<'s>(&self, scope: &mut Scope<'s, '_>) -> Gc<'s, NodeRare> {
        if let Some(r) = self.rare.get(scope) {
            return r;
        }
        let r = Gc::new(
            scope,
            NodeRare {
                listeners: MemberVec::new(),
                child_nodes: Member::empty(),
                labels: Member::empty(),
                named_attrs: Member::empty(),
                class_list: Member::empty(),
                token_lists: MemberVec::new(),
                dataset: Member::empty(),
                inline_style: Member::empty(),
                cssom_sheet: Member::empty(),
                style_sheets: Member::empty(),
                adopted: MemberVec::new(),
                svg_class_name: Member::empty(),
                implementation: Member::empty(),
                feature_policy: Member::empty(),
                validity: Member::empty(),
                attr_nodes: MemberVec::new(),
                attr_elements: MemberVec::new(),
                collections: MemberVec::new(),
                coll_index: GcCell::new(Default::default()),
                list_versions: GcCell::new(ListVersions::default()),
                doc_state: GcCell::new(Default::default()),
                base_url: GcCell::new(Default::default()),
                link_colors: GcCell::new(None),
                focused: Member::empty(),
                hovered: Member::empty(),
                mouse_down: Member::empty(),
                pointer: GcCell::new(Default::default()),
                key_active: Member::empty(),
                css_target: Member::empty(),
                current_script: Member::empty(),
                lists: MemberVec::new(),
                list_index: GcCell::new(Default::default()),
                iterators: MemberVec::new(),
                top_layer: Member::empty(),
                ranges: MemberVec::new(),
                radio_focus: MemberVec::new(),
                webgl_contexts: MemberVec::new(),
                selection: Member::empty(),
                observers: MemberVec::new(),
                nonce: GcCell::new(None),
                template_content: Member::empty(),
                template_doc: Member::empty(),
                click_in_progress: GcCell::new(false),
                label_processing_click: GcCell::new(false),
                form: GcCell::new(Default::default()),
                parser: Member::empty(),
                content_window: Member::empty(),
                doc_url: GcCell::new(None),
                id_map: Member::empty(),
                mime: GcCell::new(None),
                pi_attrs: GcCell::new(None),
                encoding: GcCell::new(None),
                styles: GcCell::new(None),
                registered: GcCell::new(Default::default()),
                style_elements: MemberVec::new(),
                scrolled_aside: crate::node_offsets::NodeOffsets::new(crate::node_offsets::List::Aside),
                offset_places: GcCell::new(Default::default()),
                image: GcCell::new(Default::default()),
                module_preload: GcCell::new(0),
                media: GcCell::new(Default::default()),
                media_error: Member::empty(),
                media_source: Member::empty(),
                play_promises: Default::default(),
                text_tracks: Member::empty(),
                track: Member::empty(),
                layout_observers: Member::empty(),
                shadow_links: Member::empty(),
                script: GcCell::new(0),
                parser_document: Member::empty(),
                canvas_context: Member::empty(),
                bitmap_context: Member::empty(),
                webgl_context: Member::empty(),
                webgpu_context: Member::empty(),
                custom: Member::empty(),
                select_type: Member::empty(),
                range_drag: GcCell::new(false),
                date_edit: GcCell::new(None),
                undo: Member::empty(),
                files: Member::empty(),
                view_transitions: Member::empty(),
                animations: Member::empty(),
                effects: Member::empty(),
            },
        );
        self.rare.set(scope, Some(r));
        r
    }

    pub(crate) fn ready(&self, scope: &mut Scope<'_, '_>) -> DocumentReadyState {
        match self.data.with(scope, |d| d.chars().next()) {
            Some('l') => DocumentReadyState::Loading,
            Some('i') => DocumentReadyState::Interactive,
            _ => DocumentReadyState::Complete,
        }
    }

    pub(crate) fn quirks(&self, scope: &mut Scope<'_, '_>) -> Quirks {
        match self.data.with(scope, |d| d.chars().nth(1)) {
            Some('l') => Quirks::Limited,
            Some('q') => Quirks::Full,
            _ => Quirks::No,
        }
    }

    /// Номер состояния разбора документа (`parser.rs`; 0 — нет).
    pub(crate) fn parse_key(&self, scope: &mut Scope<'_, '_>) -> u64 {
        self.data.with(scope, |d| d.get(2..).and_then(|k| k.parse().ok()).unwrap_or(0))
    }

    pub(crate) fn set_parse_key(&self, scope: &mut Scope<'_, '_>, key: u64) {
        let (r, q) = (self.ready(scope), self.quirks(scope));
        self.data.set(scope, doc_flags(r, q, key));
    }

    pub(crate) fn set_quirks(&self, scope: &mut Scope<'_, '_>, q: Quirks) {
        let (r, key) = (self.ready(scope), self.parse_key(scope));
        self.data.set(scope, doc_flags(r, q, key));
    }

    // --- рёбра ---

    /// `parentNode`: у `Attr` всегда `null` (его `parent` — владелец).
    pub fn parent<'s>(&self, scope: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        if self.is_attr() {
            return None;
        }
        self.parent.get(scope)
    }
    pub fn first_child<'s>(&self, scope: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        self.first_child.get(scope)
    }
    pub fn last_child<'s>(&self, scope: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        self.last_child.get(scope)
    }
    pub fn next_sibling<'s>(&self, scope: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        self.next_sibling.get(scope)
    }
    pub fn prev_sibling<'s>(&self, scope: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        self.prev_sibling.get(scope)
    }

    /// `ownerElement` узла `Attr`.
    pub(crate) fn owner_element<'s>(&self, scope: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        if self.is_attr() { self.parent.get(scope) } else { None }
    }

    pub(crate) fn set_owner_element(&self, scope: &mut Scope<'_, '_>, el: Option<Gc<'_, Node>>) {
        self.parent.set(scope, el);
    }

    /// `ownerDocument` (у документа — `None`); без записи — документ корня дерева.
    pub(crate) fn owner_document<'s>(
        this: Gc<'s, Node>,
        scope: &mut Scope<'s, '_>,
    ) -> Option<Gc<'s, Node>> {
        if this.is_document() {
            return None;
        }
        if let Some(o) = this.owner.get(scope) {
            return Some(o);
        }
        let r = root_of(scope, this);
        r.is_document().then_some(r)
    }

    pub(crate) fn set_owner(&self, scope: &mut Scope<'_, '_>, doc: Option<Gc<'_, Node>>) {
        self.owner.set(scope, doc);
    }
}

/// Корень дерева узла (`getRootNode()`).
pub(crate) fn root_of<'s>(scope: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Gc<'s, Node> {
    let mut root = n;
    while let Some(p) = root.parent(scope) {
        root = p;
    }
    root
}

/// HTML «encoding-parsing a URL» относительно документа узла: его базовый URL и кодировка.
pub(crate) fn encoding_parse_url<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, input: &str) -> Result<untra_url::Url, crate::address::InvalidUrl> {
    let url = encoding_join_url(cx, n, input);
    if url.is_valid() { Ok(url) } else { Err(crate::address::InvalidUrl) }
}

/// Как [`encoding_parse_url`], но не разобравшийся URL возвращается как есть (`KURL`).
pub(crate) fn encoding_join_url<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, input: &str) -> untra_url::Url {
    let base = <Node as NodeMethods<Dom>>::base_uri(n, cx);
    let base = untra_url::Url::parse(&base);
    let base = base.is_valid().then_some(base);
    let encoding = doc_of(cx, n).map_or(encoding_rs::UTF_8, |d| document_encoding(cx, d));
    crate::address::encoding_join(base.as_ref(), input, encoding)
}

/// HTML «fallback base URL» документа: окна — [`Window::fallback_base`], без окна — собственный URL.
pub(crate) fn fallback_base_url<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> untra_url::Url {
    match window_of(cx, doc) {
        Some(w) => w.fallback_base(cx),
        None => untra_url::Url::parse(&document_own_url(cx, doc).unwrap_or_else(|| ABOUT_BLANK.into())),
    }
}

/// DOM «encoding» документа (Blink `Document::Encoding`, своя у каждого документа): у
/// документа окна — данная загрузкой, у документа без окна — снятая ([`NodeRare::encoding`]),
/// иначе UTF-8.
pub(crate) fn document_encoding<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> &'static encoding_rs::Encoding {
    if let Some(w) = window_of(cx, doc) {
        return w.encoding();
    }
    doc.rare(cx).and_then(|r| r.encoding.get(cx)).unwrap_or(encoding_rs::UTF_8)
}

/// Документ узла (у документа — он сам).
pub(crate) fn doc_of<'s>(scope: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if n.is_document() { Some(n) } else { Node::owner_document(n, scope) }
}

/// Адрес узла — ключ индексов вместо перебора списков. Сборщик узлы не двигает; ключ верен, пока узел жив.
pub(crate) fn address(n: Gc<'_, Node>) -> usize {
    std::ptr::from_ref::<Node>(&n) as usize
}

/// Следующий узел в порядке дерева внутри `root`.
pub fn next_in_tree<'s>(
    scope: &mut Scope<'s, '_>,
    n: Gc<'s, Node>,
    root: Gc<'s, Node>,
) -> Option<Gc<'s, Node>> {
    if let Some(c) = n.first_child(scope) {
        return Some(c);
    }
    let mut cur = n;
    loop {
        if Gc::ptr_eq(cur, root) {
            return None;
        }
        if let Some(s) = cur.next_sibling(scope) {
            return Some(s);
        }
        cur = cur.parent(scope)?;
    }
}

/// Отсоединяет узел от родителя.
pub fn detach<'s>(scope: &mut Scope<'s, '_>, child: Gc<'s, Node>) {
    let Some(parent) = child.parent(scope) else {
        return;
    };
    crate::rendering::child_changed(scope, parent, child);
    let connected = bump_structure(scope, TreeBump::Detach, parent, child);
    // Плотный индекс стилей держит удалённое поддерево до следующей сборки (`style::note_structure`).
    if let Some(doc) = Node::owner_document(child, scope)
        && let Some(r) = doc.rare(scope)
        && !r.iterators.is_empty(scope)
    {
        crate::traverse::pre_remove(scope, child, doc);
    }
    if let Some(doc) = crate::range::registry(scope, child) {
        crate::range::on_remove(scope, doc, child, parent);
    }
    // Слоты: сигнал до отсоединения, карта корня — после (корень `parent` тот же).
    let shadow_root = crate::shadow::any().then(|| {
        crate::slots::before_remove(scope, parent, child);
        root_of(scope, parent)
    });
    let prev = child.prev_sibling(scope);
    let next = child.next_sibling(scope);
    match prev {
        Some(p) => p.next_sibling.set(scope, next),
        None => parent.first_child.set(scope, next),
    }
    match next {
        Some(nx) => nx.prev_sibling.set(scope, prev),
        None => parent.last_child.set(scope, prev),
    }
    child.parent.set(scope, None);
    child.prev_sibling.set(scope, None);
    child.next_sibling.set(scope, None);
    child_list_changed(scope, parent, child, false);
    crate::id_map::removed(scope, parent, child);
    if connected {
        crate::base_element::subtree_changed(scope, parent, child);
    }
    if let Some(root) = shadow_root {
        crate::slots::removed(scope, root, child);
    }
    crate::top_layer::removed(scope, child);
    crate::forms::removed(scope, parent, child);
    crate::radio_group::removed(scope, child);
    crate::collections::form_names::removed(scope, parent, child);
    crate::frames::removed(scope, parent, child);
    crate::subresources::removed(scope, parent, child);
    crate::text_track::removed(scope, parent, child);
    crate::custom_elements::removed(scope, parent, child);
}

/// Вставляет `child` в `parent` перед `before` (или в конец). Без проверок и
/// без смены документа-владельца.
pub fn insert<'s>(
    scope: &mut Scope<'s, '_>,
    parent: Gc<'s, Node>,
    child: Gc<'s, Node>,
    before: Option<Gc<'s, Node>>,
) {
    detach(scope, child);
    crate::rendering::child_changed(scope, parent, child);
    let connected = bump_structure(scope, TreeBump::Insert, parent, child);
    let prev = match before {
        Some(b) => b.prev_sibling(scope),
        None => parent.last_child(scope),
    };
    child.parent.set(scope, Some(parent));
    child.prev_sibling.set(scope, prev);
    child.next_sibling.set(scope, before);
    match prev {
        Some(p) => p.next_sibling.set(scope, Some(child)),
        None => parent.first_child.set(scope, Some(child)),
    }
    match before {
        Some(b) => b.prev_sibling.set(scope, Some(child)),
        None => parent.last_child.set(scope, Some(child)),
    }
    child_list_changed(scope, parent, child, true);
    crate::id_map::inserted(scope, parent, child);
    if connected {
        crate::base_element::subtree_changed(scope, parent, child);
    }
    if let Some(doc) = crate::range::registry(scope, parent) {
        crate::range::on_insert(scope, doc, parent, child);
    }
    crate::slots::inserted(scope, parent, child);
    crate::cssom_sheets::roots_inserted(scope, child);
    crate::collections::form_names::inserted(scope, child);
    crate::forms::inserted(scope, child);
    crate::html_dialog::inserted(scope, child);
    crate::text_track::inserted(scope, parent, child);
    crate::custom_elements::inserted(scope, child);
}

/// Сцепленный текст дочерних Text-узлов («child text content»).
pub fn child_text_content<'s>(scope: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> String {
    let mut s = String::new();
    let mut c = n.first_child(scope);
    while let Some(ch) = c {
        if ch.is_text() {
            s.push_str(&ch.data(scope));
        }
        c = ch.next_sibling(scope);
    }
    s
}

pub(crate) fn first_child_where<'s>(
    scope: &mut Scope<'s, '_>,
    parent: Gc<'s, Node>,
    f: impl Fn(&Node) -> bool,
) -> Option<Gc<'s, Node>> {
    let mut c = parent.first_child(scope);
    while let Some(ch) = c {
        if f(&ch) {
            return Some(ch);
        }
        c = ch.next_sibling(scope);
    }
    None
}

pub(crate) fn is_inclusive_ancestor<'s>(
    scope: &mut Scope<'s, '_>,
    anc: Gc<'s, Node>,
    n: Gc<'s, Node>,
) -> bool {
    let mut cur = Some(n);
    while let Some(c) = cur {
        if Gc::ptr_eq(c, anc) {
            return true;
        }
        cur = c.parent(scope);
    }
    false
}

thread_local! {
    /// Версия дерева (Blink `Document::DomTreeVersion`): растёт при каждой вставке,
    /// отсоединении, смене атрибута, данных узла, состояния формы и цели `:target`, в том числе
    /// в отсоединённых поддеревьях (кэши списков форм и `labels`, назначенных узлов слота,
    /// итератора XPath действуют, пока версия та же).
    static TREE_VERSION: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// На потоке есть живые списки элементов: без них мутации к корню не поднимаются (Blink
    /// `Document::ShouldInvalidateNodeListCaches`).
    static LISTS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Мутации глубже [`CONNECTED_WALK`] от корня: меняют версии всех списков.
    static DEEP_VERSIONS: std::cell::Cell<ListVersions> =
        const { std::cell::Cell::new(ListVersions { element: 0, class: 0, name: 0, href: 0 }) };
    /// Версия входов стилей и раскладки (`style.rs`): как [`TREE_VERSION`], но мутации
    /// отсоединённых узлов её не двигают — Blink `Node::SetNeedsStyleRecalc` метит стиль только
    /// `InActiveDocument()`, а вставка поддерева в документ (`ContainerNode::ChildrenChanged` →
    /// `InsertedInto` подключённого) метит его целиком.
    static STYLE_VERSION: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Сдвиги [`STYLE_VERSION`] с точечной инвалидацией ([`point_version`]).
    static POINT_VERSION: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Что менялось под корнем живых списков элементов (Blink `NodeListInvalidationType`): каждая
/// часть только растёт.
#[derive(Clone, Copy, Default)]
pub(crate) struct ListVersions {
    /// Вставки и отсоединения элементов.
    element: u64,
    /// Смены значения атрибутов `class`, `name`, `href`.
    class: u64,
    name: u64,
    href: u64,
}

/// От чего, кроме состава элементов, зависит список.
#[derive(Clone, Copy)]
pub(crate) enum ListDep {
    Elements,
    Class,
    Name,
    Href,
}

/// Версия списков элементов с корнем `root`; пока она та же, кэш списка верен. Заводит корню
/// [`NodeRare`]: без неё [`bump_lists`] сдвигать нечего.
pub(crate) fn list_version<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, dep: ListDep) -> u64 {
    LISTS.with(|l| l.set(true));
    let of = |v: ListVersions| {
        v.element.wrapping_add(match dep {
            ListDep::Elements => 0,
            ListDep::Class => v.class,
            ListDep::Name => v.name,
            ListDep::Href => v.href,
        })
    };
    let own = of(root.ensure_rare(cx).list_versions.get(cx));
    own.wrapping_add(of(DEEP_VERSIONS.with(std::cell::Cell::get)))
}

/// Сдвигает версии списков с корнем в `from` и его предках (Blink
/// `ContainerNode::InvalidateNodeListCachesInAncestors`).
fn bump_lists<'s>(cx: &mut Scope<'s, '_>, from: Gc<'s, Node>, f: impl Fn(&mut ListVersions)) {
    if !LISTS.with(std::cell::Cell::get) {
        return;
    }
    let mut cur = from;
    for _ in 0..CONNECTED_WALK {
        if let Some(r) = cur.rare(cx) {
            r.list_versions.with(cx, &f);
        }
        match cur.parent(cx) {
            Some(p) => cur = p,
            None => return,
        }
    }
    DEEP_VERSIONS.with(|c| {
        let mut v = c.get();
        f(&mut v);
        c.set(v);
    });
}

/// Сменились классы элемента `el`.
pub(crate) fn class_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    bump_lists(cx, el, |v| v.class = v.class.wrapping_add(1));
}

/// Живые списки после вставки (`inserted`) или отсоединения `child` у `parent`: рёбра дерева уже
/// новые. Текст и комментарии состав списков элементов не меняют.
fn child_list_changed<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Node>, child: Gc<'s, Node>, inserted: bool) {
    if let Some(l) = parent.rare(cx).and_then(|r| r.child_nodes.get(cx)) {
        l.children_changed(cx, inserted);
    }
    if child.is_element() {
        bump_lists(cx, parent, |v| v.element = v.element.wrapping_add(1));
    }
}

pub(crate) fn bump_version() -> Edit {
    crate::collections::form_names::version_bumped();
    bumped(TreeBump::Other, true, false)
}

/// Как [`bump_version`], но сменилась цель `referenceTarget` (`form_names::retargeted`).
pub(crate) fn bump_retargeted() -> Edit {
    crate::collections::form_names::retargeted();
    bumped(TreeBump::Other, true, false)
}

/// Версия входов стилей и раскладки ([`STYLE_VERSION`]).
pub(crate) fn style_version() -> u64 {
    STYLE_VERSION.with(std::cell::Cell::get)
}

/// Число сдвигов [`STYLE_VERSION`], записанных точечной инвалидацией в стили документа
/// (`style::note_dirty`): сдвиги сверх них требуют полной пересборки стилей.
pub(crate) fn point_version() -> u64 {
    POINT_VERSION.with(std::cell::Cell::get)
}

/// Что изменилось у подключённого элемента — для точечной инвалидации его стилей (Blink
/// `StyleEngine::AttributeChangedForElement`, `PseudoStateChanged`, `ChildrenChanged` текста).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StyleDirt<'a> {
    /// Атрибут с локальным именем.
    Attr(&'a str),
    /// Данные текстового ребёнка.
    Data,
    /// Состояние элемента формы.
    Form,
    /// Внутреннее состояние элемента, которое читают псевдоклассы `states` (Blink
    /// `PseudoStateChanged`) и стиль самого элемента (верхний слой, инертность).
    State(&'static [untra_style::DomState]),
    /// Выборка анимаций элемента (Blink `Element::SetNeedsAnimationStyleRecalc`): действует только
    /// через стиль.
    Animation,
}

/// Запись того же значения: версия стилей стоит (Blink `Element::WillModifyAttribute` зовёт
/// `AttributeChangedForElement` только при смене значения).
fn same_value(why: TreeBump) -> bool {
    matches!(why, TreeBump::AttrSame | TreeBump::DataSame | TreeBump::FormSame)
}

/// Учёт сдвига с причиной `why`: версия дерева растёт всегда, версия стилей — у подключённого узла
/// при смене значения; `point` — сдвиг записан точечной инвалидацией.
fn bumped(why: TreeBump, connected: bool, point: bool) -> Edit {
    count_bump(why, connected);
    TREE_VERSION.with(|v| v.set(v.get().wrapping_add(1)));
    if connected && !same_value(why) {
        STYLE_VERSION.with(|v| v.set(v.get().wrapping_add(1)));
        if point {
            POINT_VERSION.with(|v| v.set(v.get().wrapping_add(1)));
        }
    }
    Edit::recorded()
}

/// [`bumped`] с записью `dirt` в стили документа элемента, если сдвигается версия стилей.
fn bumped_with<'s>(cx: &mut Scope<'s, '_>, why: TreeBump, connected: bool, dirt: Option<(Gc<'s, Node>, StyleDirt<'_>)>) -> Edit {
    let point = connected && !same_value(why) && dirt.is_some_and(|(n, d)| crate::style::note_dirty(cx, n, d));
    bumped(why, connected, point)
}

/// Причина сдвига версии дерева (профилирование инвалидации стилей и раскладки,
/// [`tree_bumps_for_testing`]). `*Same` — запись того же значения.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeBump {
    Insert,
    Detach,
    Attr,
    AttrSame,
    Data,
    DataSame,
    Form,
    FormSame,
    /// Прочее: слоты, `:target`, пользовательские элементы; без узла считается подключённым.
    Other,
}

const BUMP_KINDS: usize = 9;
/// След инвалидации: файл, начало и сдвиги на прошлой строке.
type TraceState = (std::fs::File, std::time::Instant, [[u64; 2]; BUMP_KINDS]);
const BUMP_NAMES: [&str; BUMP_KINDS] = ["insert", "detach", "attr", "attr=", "data", "data=", "form", "form=", "other"];

thread_local! {
    /// Сдвиги версии по причине: `[причина][узел подключён]`.
    static BUMPS: std::cell::Cell<[[u64; 2]; BUMP_KINDS]> = const { std::cell::Cell::new([[0; 2]; BUMP_KINDS]) };
    /// Файл покадрового следа инвалидации (`UNTRA_STYLE_TRACE`) и сдвиги на прошлой строке.
    static TRACE: std::cell::RefCell<Option<TraceState>> =
        std::cell::RefCell::new(std::env::var_os("UNTRA_STYLE_TRACE").and_then(|p| {
            std::fs::OpenOptions::new().create(true).append(true).open(p).ok()
        }).map(|f| (f, std::time::Instant::now(), [[0; 2]; BUMP_KINDS])));
}

fn count_bump(why: TreeBump, connected: bool) {
    BUMPS.with(|b| {
        let mut v = b.get();
        v[why as usize][usize::from(connected)] += 1;
        b.set(v);
    });
}

/// Вставка (`Insert`) или удаление (`Detach`) ребёнка `child` у `parent`: сдвиг версии с записью
/// в стили документа (`style::note_structure`, Blink `ContainerNode::ChildrenChanged`). Возврат —
/// подключён ли `parent` ([`connected_for_style`]).
fn bump_structure<'s>(cx: &mut Scope<'s, '_>, why: TreeBump, parent: Gc<'s, Node>, child: Gc<'s, Node>) -> bool {
    crate::cssom_sheets::tree_changed(cx, parent, child, why == TreeBump::Detach);
    crate::collections::form_names::structure_changed(cx, child);
    let connected = connected_for_style(cx, parent);
    let point = connected && crate::style::note_structure(cx, parent, child, why == TreeBump::Insert);
    bumped(why, connected, point).silent("решено до правки: rendering::child_changed");
    connected
}

/// Сдвиг версии дерева мутацией элемента `el` с причиной `why` и точечной инвалидацией его стилей
/// по `dirt`.
pub(crate) fn bump_dirty<'s>(cx: &mut Scope<'s, '_>, why: TreeBump, el: Gc<'s, Node>, dirt: StyleDirt<'_>) -> Edit {
    if let (TreeBump::Other, StyleDirt::State(_)) = (why, dirt) {
        crate::collections::form_names::version_bumped();
    }
    let connected = connected_for_style(cx, el);
    if let (TreeBump::Attr, StyleDirt::Attr(name)) = (why, dirt) {
        match name {
            "class" => class_changed(cx, el),
            "name" => bump_lists(cx, el, |v| v.name = v.name.wrapping_add(1)),
            "href" => bump_lists(cx, el, |v| v.href = v.href.wrapping_add(1)),
            _ => {}
        }
    }
    bumped_with(cx, why, connected, Some((el, dirt)))
}

/// Предел шагов к корню в [`connected_for_style`]: узел глубже считается подключённым.
const CONNECTED_WALK: u32 = 128;

/// DOM «connected» (с учётом теней) для версии стилей — не дальше [`CONNECTED_WALK`] шагов
/// к корню: флага подключённости, как Blink `kIsConnectedFlag`, у узла нет, а полный подъём
/// на каждую мутацию квадратичен при сборке глубокого поддерева. Не дошли — считается
/// подключённым (лишняя пересборка стилей, но не пропущенная).
fn connected_for_style<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
    let mut cur = n;
    for _ in 0..CONNECTED_WALK {
        match cur.parent(cx) {
            Some(p) => cur = p,
            None => match crate::shadow::host_of(cx, cur) {
                Some(h) => cur = h,
                None => return cur.is_document(),
            },
        }
    }
    true
}

/// Число сдвигов версии дерева на потоке с причиной `why` у подключённого (`connected`; так же
/// узел глубже [`CONNECTED_WALK`]) или отсоединённого узла.
pub fn tree_bumps_for_testing(why: TreeBump, connected: bool) -> u64 {
    BUMPS.with(|b| b.get()[why as usize][usize::from(connected)])
}

/// Строка следа инвалидации (`UNTRA_STYLE_TRACE=<файл>`): время от старта потока, событие и
/// сдвиги версии с прошлой строки (`причина:подключённых/отсоединённых`), затем с начала потока
/// `class:чтений/проверок/построений` ([`crate::attr_list::ClassMatchCounts`]).
pub(crate) fn trace(event: impl FnOnce() -> String) {
    TRACE.with(|t| {
        let mut t = t.borrow_mut();
        let Some((f, start, last)) = t.as_mut() else {
            return;
        };
        let now = BUMPS.with(std::cell::Cell::get);
        let mut line = format!("{:>8} {}", start.elapsed().as_millis(), event());
        for (i, name) in BUMP_NAMES.iter().enumerate() {
            let (c, d) = (now[i][1] - last[i][1], now[i][0] - last[i][0]);
            if c + d > 0 {
                line.push_str(&format!(" {name}:{c}/{d}"));
            }
        }
        *last = now;
        let class = crate::attr_list::class_match_counts_for_testing();
        line.push_str(&format!(" class:{}/{}/{}", class.scans, class.checks, class.builds));
        line.push('\n');
        let _ = std::io::Write::write_all(f, line.as_bytes());
    });
}

pub(crate) fn tree_version() -> u64 {
    TREE_VERSION.with(std::cell::Cell::get)
}

/// `nodeType`.
pub(crate) fn node_type(n: &Node) -> u16 {
    match n.kind {
        NodeKind::Element { .. } => 1,
        NodeKind::Attr { .. } => 2,
        NodeKind::Text => 3,
        NodeKind::CData => 4,
        NodeKind::Pi { .. } => 7,
        NodeKind::Comment => 8,
        NodeKind::Document { .. } => 9,
        NodeKind::Doctype { .. } => 10,
        NodeKind::Fragment => 11,
    }
}

/// `nodeName`.
pub(crate) fn node_name<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> String {
    match &n.kind {
        NodeKind::Document { .. } => "#document".into(),
        NodeKind::Doctype { name } => name.clone(),
        NodeKind::Element { name, .. } => {
            let html_doc = Node::owner_document(n, cx).is_none_or(|d| d.doc_type() == DocType::Html);
            tag_name(name, html_doc)
        }
        NodeKind::Text => "#text".into(),
        NodeKind::CData => "#cdata-section".into(),
        NodeKind::Comment => "#comment".into(),
        NodeKind::Pi { target } => target.clone(),
        NodeKind::Fragment => "#document-fragment".into(),
        NodeKind::Attr { name } => qname(name),
    }
}

/// `tagName`: у HTML-элемента HTML-документа (`html_doc`) — в верхнем регистре.
fn tag_name(name: &QualName, html_doc: bool) -> String {
    let q = qname(name);
    if html_doc && name.ns == ns!(html) { q.to_ascii_uppercase() } else { q }
}

/// Значение узла `Attr`: у владельца, иначе собственное.
pub(crate) fn attr_value<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Node>) -> String {
    if let (Some(el), NodeKind::Attr { name }) = (a.owner_element(cx), &a.kind) {
        let v = el.with_attrs(cx, |v| v.iter().find(|x| same_name(&x.name, name)).map(|x| x.value.clone()));
        if let Some(v) = v {
            return v;
        }
    }
    a.data(cx)
}

impl EventTargetMethods<Dom> for Node {
    fn add_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<AddEventListenerOptionsOrBoolean<'s>>,
    ) {
        events::add_event_listener(cx, Target::Node(this), type_, listener, options);
    }

    fn remove_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<BooleanOrEventListenerOptions>,
    ) {
        events::remove_event_listener(cx, Target::Node(this), &type_, listener, options);
    }

    fn dispatch_event<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        event: Gc<'s, crate::Event>,
    ) -> Fallible<bool> {
        events::dispatch_event(cx, Target::Node(this), event)
    }
}

impl NodeMethods<Dom> for Node {
    fn node_type<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> u16 {
        node_type(&this)
    }

    fn node_name<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        node_name(cx, this)
    }

    /// HTML: базовый URL документа узла.
    fn base_uri<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        let Some(doc) = doc_of(cx, this) else { return ABOUT_BLANK.into() };
        if let Some(u) = crate::base_element::frozen_url(cx, doc) {
            return u.as_str().to_owned();
        }
        match window_of(cx, doc) {
            Some(w) => w.fallback_base(cx).as_str().to_owned(),
            None => document_own_url(cx, doc).unwrap_or_else(|| ABOUT_BLANK.into()),
        }
    }

    fn is_connected<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        crate::shadow::including_root(cx, this).is_document()
    }

    fn owner_document<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        Node::owner_document(this, cx)
    }

    fn parent_node<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        this.parent(cx)
    }

    fn parent_element<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        this.parent(cx).filter(|p| p.is_element())
    }

    fn has_child_nodes<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.first_child(cx).is_some()
    }

    fn child_nodes<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, NodeList> {
        let rare = this.ensure_rare(cx);
        if let Some(l) = rare.child_nodes.get(cx) {
            return l;
        }
        let l = NodeList::new(cx, this);
        rare.child_nodes.set(cx, Some(l));
        l
    }

    fn first_child<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        this.first_child.get(cx)
    }

    fn last_child<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        this.last_child.get(cx)
    }

    fn previous_sibling<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        this.prev_sibling.get(cx)
    }

    fn next_sibling<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        this.next_sibling.get(cx)
    }

    fn get_root_node<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        options: GetRootNodeOptions,
    ) -> Gc<'s, Node> {
        if options.composed { crate::shadow::including_root(cx, this) } else { root_of(cx, this) }
    }

    fn node_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<String> {
        match this.kind {
            NodeKind::Text | NodeKind::CData | NodeKind::Comment | NodeKind::Pi { .. } => Some(this.data(cx)),
            NodeKind::Attr { .. } => Some(attr_value(cx, this)),
            _ => None,
        }
    }

    fn set_node_value<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        value: Option<String>,
    ) -> Fallible<()> {
        crate::tree::set_value(cx, this, value.unwrap_or_default());
        Ok(())
    }

    fn text_content<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<String> {
        match this.kind {
            NodeKind::Document { .. } | NodeKind::Doctype { .. } => None,
            NodeKind::Element { .. } | NodeKind::Fragment => Some(crate::tree::descendant_text(cx, this)),
            NodeKind::Text | NodeKind::CData | NodeKind::Comment | NodeKind::Pi { .. } => Some(this.data(cx)),
            NodeKind::Attr { .. } => Some(attr_value(cx, this)),
        }
    }

    fn set_text_content<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        value: Option<String>,
    ) -> Fallible<()> {
        let value = value.unwrap_or_default();
        match this.kind {
            NodeKind::Document { .. } | NodeKind::Doctype { .. } => {}
            NodeKind::Element { .. } | NodeKind::Fragment => {
                // Blink `Node::setTextContent`: единственный текстовый ребёнок с тем же текстом
                // остаётся, если за изменениями никто не наблюдает.
                if !value.is_empty()
                    && !crate::mutation::observing()
                    && this.first_child(cx).is_some_and(|c| c.is_text() && c.next_sibling(cx).is_none() && c.data.with(cx, |d| *d == value))
                {
                    return Ok(());
                }
                crate::tree::replace_all_with_text(cx, this, value);
            }
            NodeKind::Text | NodeKind::CData | NodeKind::Comment | NodeKind::Pi { .. } | NodeKind::Attr { .. } => {
                crate::tree::set_value(cx, this, value);
            }
        }
        Ok(())
    }

    fn normalize<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        crate::tree::normalize(cx, this);
    }

    fn clone_node<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        deep: bool,
    ) -> Fallible<Gc<'s, Node>> {
        if this.is_shadow_root() {
            return Err(dom_err("NotSupportedError", "ShadowRoot nodes are not clonable."));
        }
        Ok(crate::tree::clone_node(cx, this, deep))
    }

    fn is_equal_node<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        other: Option<Gc<'s, Node>>,
    ) -> bool {
        other.is_some_and(|o| crate::tree::is_equal(cx, this, o))
    }

    fn lookup_prefix<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        namespace: Option<String>,
    ) -> Option<String> {
        Node::lookup_prefix(this, cx, namespace.as_deref())
    }

    fn lookup_namespace_uri<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        prefix: Option<String>,
    ) -> Option<String> {
        Node::lookup_namespace_uri(this, cx, prefix.as_deref())
    }

    fn is_default_namespace<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        namespace: Option<String>,
    ) -> bool {
        Node::is_default_namespace(this, cx, namespace.as_deref())
    }

    fn is_same_node<'s>(
        this: Gc<'s, Self>,
        _cx: &mut Scope<'s, '_>,
        other: Option<Gc<'s, Node>>,
    ) -> bool {
        other.is_some_and(|o| Gc::ptr_eq(this, o))
    }

    fn compare_document_position<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        other: Gc<'s, Node>,
    ) -> u16 {
        crate::tree::compare_position(cx, this, other)
    }

    fn contains<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        other: Option<Gc<'s, Node>>,
    ) -> bool {
        other.is_some_and(|o| is_inclusive_ancestor(cx, this, o))
    }

    fn insert_before<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        node: Gc<'s, Node>,
        child: Option<Gc<'s, Node>>,
    ) -> Fallible<Gc<'s, Node>> {
        crate::tree::pre_insert(cx, node, this, child)?;
        Ok(node)
    }

    fn append_child<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        node: Gc<'s, Node>,
    ) -> Fallible<Gc<'s, Node>> {
        crate::tree::pre_insert(cx, node, this, None)?;
        Ok(node)
    }

    fn replace_child<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        node: Gc<'s, Node>,
        child: Gc<'s, Node>,
    ) -> Fallible<Gc<'s, Node>> {
        crate::tree::replace(cx, this, node, child)?;
        Ok(child)
    }

    fn remove_child<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        child: Gc<'s, Node>,
    ) -> Fallible<Gc<'s, Node>> {
        match child.parent(cx) {
            Some(p) if Gc::ptr_eq(p, this) => match crate::tree::remove_node(cx, child, false) {
                None => Ok(child),
                Some(why) => Err(dom_err("NotFoundError", why)),
            },
            _ => Err(dom_err(
                "NotFoundError",
                "The node to be removed is not a child of this node.",
            )),
        }
    }
}

/// DOM «locate a namespace», шаги 1–4 у одного элемента (Blink `Node::lookupNamespaceURI`):
/// `Some(ответ)` — решено здесь, `None` — идти к родителю-элементу. Атрибуты Blink сверяет
/// только по префиксу и локальному имени, в порядке элемента; пустое значение — `null`.
fn locate_namespace_at(name: &QualName, attrs: &[Attr], prefix: Option<&str>) -> Option<Option<String>> {
    match prefix {
        Some("xml") => return Some(Some(crate::xml_parse::XML_NS.into())),
        Some("xmlns") => return Some(Some(crate::xml_parse::XMLNS_NS.into())),
        _ => {}
    }
    if name.ns != ns!() && name.prefix.as_deref() == prefix {
        return Some(Some(name.ns.to_string()));
    }
    attrs.iter().find_map(|x| {
        let hit = (x.name.prefix.as_deref() == Some("xmlns") && Some(&*x.name.local) == prefix)
            || (&*x.name.local == "xmlns" && prefix.is_none());
        hit.then(|| (!x.value.is_empty()).then(|| x.value.clone()))
    })
}

/// Blink `Element::LocateNamespacePrefix` у одного элемента (без подъёма к родителю).
fn locate_prefix_at(name: &QualName, attrs: &[Attr], ns: &str) -> Option<String> {
    if let Some(p) = &name.prefix
        && &*name.ns == ns
    {
        return Some(p.to_string());
    }
    attrs.iter().find(|x| x.name.prefix.as_deref() == Some("xmlns") && x.value == ns).map(|x| x.name.local.to_string())
}

/// Поиск пространств имён (Blink `Node::lookupNamespaceURI`, `lookupPrefix`, `isDefaultNamespace`).
impl Node {
    /// Элемент, от которого ищется пространство: сам элемент, `documentElement`
    /// документа, владелец `Attr`, у фрагмента и doctype — нет, иначе родитель-элемент.
    fn namespace_context<'s>(this: Gc<'s, Node>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        match this.kind {
            NodeKind::Element { .. } => Some(this),
            NodeKind::Document { .. } => crate::document::document_element(cx, this),
            NodeKind::Fragment | NodeKind::Doctype { .. } => None,
            NodeKind::Attr { .. } => this.owner_element(cx),
            _ => this.parent(cx).filter(|p| p.is_element()),
        }
    }

    /// `Node.lookupNamespaceURI(prefix)`: пустой префикс — `null`.
    pub(crate) fn lookup_namespace_uri<'s>(
        this: Gc<'s, Node>,
        cx: &mut Scope<'s, '_>,
        prefix: Option<&str>,
    ) -> Option<String> {
        let prefix = prefix.filter(|p| !p.is_empty());
        let mut cur = Node::namespace_context(this, cx);
        while let Some(el) = cur {
            let name = el.qual_name()?;
            if let Some(found) = el.with_attrs(cx, |a| locate_namespace_at(name, a, prefix)) {
                return found;
            }
            cur = el.parent(cx).filter(|p| p.is_element());
        }
        None
    }

    /// `Node.lookupPrefix(namespace)`: пустое пространство — `null`.
    pub(crate) fn lookup_prefix<'s>(
        this: Gc<'s, Node>,
        cx: &mut Scope<'s, '_>,
        namespace: Option<&str>,
    ) -> Option<String> {
        let ns = namespace.filter(|n| !n.is_empty())?;
        let mut cur = Node::namespace_context(this, cx);
        while let Some(el) = cur {
            let name = el.qual_name()?;
            if let Some(found) = el.with_attrs(cx, |a| locate_prefix_at(name, a, ns)) {
                return Some(found);
            }
            cur = el.parent(cx).filter(|p| p.is_element());
        }
        None
    }

    /// `Node.isDefaultNamespace(namespace)`: пустое пространство — `null`.
    pub(crate) fn is_default_namespace<'s>(
        this: Gc<'s, Node>,
        cx: &mut Scope<'s, '_>,
        namespace: Option<&str>,
    ) -> bool {
        let ns = namespace.filter(|n| !n.is_empty());
        Node::lookup_namespace_uri(this, cx, None).as_deref() == ns
    }
}

/// Обработчики событий узла (`Document`, `Element`, `HTMLElement`): одна карта.
macro_rules! node_event_handlers {
    () => {
        fn event_handler<'s>(
            this: Gc<'s, Self>,
            cx: &mut Scope<'s, '_>,
            name: &'static str,
        ) -> Option<JsObject<'s>> {
            let rare = this.rare(cx)?;
            events::current_handler(cx, events::Target::Node(this), &rare.listeners, name)
        }
        fn set_event_handler<'s>(
            this: Gc<'s, Self>,
            cx: &mut Scope<'s, '_>,
            name: &'static str,
            value: Option<JsObject<'s>>,
        ) {
            let rare = match value {
                Some(_) => this.ensure_rare(cx),
                None => match this.rare(cx) {
                    Some(r) => r,
                    None => return,
                },
            };
            events::set_event_handler(cx, &rare.listeners, name, value);
        }
    };
}
pub(crate) use node_event_handlers;

#[cfg(test)]
mod tests {
    use super::{Attr, locate_namespace_at, locate_prefix_at};
    use html5ever::{LocalName, Namespace, Prefix, QualName};

    fn qn(prefix: Option<&str>, ns: &str, local: &str) -> QualName {
        QualName::new(prefix.map(Prefix::from), Namespace::from(ns), LocalName::from(local))
    }

    fn attr(prefix: Option<&str>, ns: &str, local: &str, value: &str) -> Attr {
        Attr { name: qn(prefix, ns, local), value: value.into() }
    }

    const XMLNS: &str = "http://www.w3.org/2000/xmlns/";

    #[test]
    fn locate_namespace_steps() {
        let el = qn(Some("p"), "urn:p", "a");
        let none: &[Attr] = &[];
        let found = |n: &QualName, a: &[Attr], p: Option<&str>| locate_namespace_at(n, a, p);
        assert_eq!(found(&el, none, Some("xml")), Some(Some("http://www.w3.org/XML/1998/namespace".into())));
        assert_eq!(found(&el, none, Some("xmlns")), Some(Some(XMLNS.into())));
        assert_eq!(found(&el, none, Some("p")), Some(Some("urn:p".into())));
        assert_eq!(found(&el, none, None), None);
        // Элемент без пространства не отвечает за свой (нулевой) префикс.
        assert_eq!(found(&qn(None, "", "a"), none, None), None);
        assert_eq!(found(&qn(None, "urn:d", "a"), none, None), Some(Some("urn:d".into())));
        let attrs = [
            attr(Some("xmlns"), XMLNS, "q", "urn:q"),
            attr(None, XMLNS, "xmlns", "urn:d"),
            attr(Some("xmlns"), XMLNS, "e", ""),
        ];
        assert_eq!(found(&el, &attrs, Some("q")), Some(Some("urn:q".into())));
        assert_eq!(found(&el, &attrs, None), Some(Some("urn:d".into())));
        assert_eq!(found(&el, &attrs, Some("e")), Some(None));
        assert_eq!(found(&el, &attrs, Some("z")), None);
        // Как Blink: пространство атрибута не сверяется (`xmlns` HTML-разборщика — без него).
        assert_eq!(found(&el, &[attr(None, "", "xmlns", "urn:h")], None), Some(Some("urn:h".into())));
        // Первое совпадение решает, даже пустое.
        let two = [attr(None, "", "xmlns", ""), attr(None, XMLNS, "xmlns", "urn:x")];
        assert_eq!(found(&el, &two, None), Some(None));
    }

    #[test]
    fn locate_prefix_steps() {
        let el = qn(Some("p"), "urn:p", "a");
        assert_eq!(locate_prefix_at(&el, &[], "urn:p"), Some("p".into()));
        assert_eq!(locate_prefix_at(&qn(None, "urn:p", "a"), &[], "urn:p"), None);
        let attrs = [attr(None, XMLNS, "xmlns", "urn:q"), attr(Some("xmlns"), XMLNS, "b", "urn:q"), attr(Some("xmlns"), XMLNS, "c", "urn:q")];
        assert_eq!(locate_prefix_at(&el, &attrs, "urn:q"), Some("b".into()));
        assert_eq!(locate_prefix_at(&el, &attrs, "urn:z"), None);
    }
}
