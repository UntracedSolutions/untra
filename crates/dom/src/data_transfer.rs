//! `DataTransfer`, `DataTransferItemList`, `DataTransferItem` (HTML «drag and drop») как Blink
//! `core/clipboard/data_transfer*.cc`, `data_object*.cc` (Chrome 157). Объект создаёт страница
//! (`new DataTransfer()`) или движок для события — с режимом доступа [`DataTransferAccess`].

use crate::Dom;
use crate::file_list::FileList;
use crate::hints::is_space_or_newline;
use std::cell::Cell;
use untra_bindings::{DataTransferItemListMethods, DataTransferItemMethods, DataTransferMethods};
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{Error, Fallible, Gc, GcCell, JsFunction, JsValue, Member, MemberVec, Root, Scope, Trace, TracedRef, Wrappable, WrapperSlot};
use untra_web::Blob;

const PLAIN: &str = "text/plain";
const URI_LIST: &str = "text/uri-list";

/// Режим доступа страницы (Blink `DataTransferAccessPolicy`); действует и на уже выданные `items` и их элементы.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DataTransferAccess {
    /// Закрыт: после события буфера обмена. Обратно не открывается.
    Numb,
    /// Чтение и запись: `copy`, `cut`, `dragstart`, `new DataTransfer()`.
    Writable,
    /// Видны только виды и типы: `dragover` и другие до `drop`.
    TypesReadable,
    /// Только чтение: `paste`, `drop`.
    Readable,
}

impl DataTransferAccess {
    fn types(self) -> bool {
        self != DataTransferAccess::Numb
    }

    fn data(self) -> bool {
        matches!(self, DataTransferAccess::Readable | DataTransferAccess::Writable)
    }
}

/// Назначение (Blink `DataTransferType`): у буфера обмена `dropEffect` и `effectAllowed` не меняются.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DataTransferKind {
    CopyAndPaste,
    DragAndDrop,
}

/// Запись для движка: [`DataTransfer::entries`].
pub enum DataTransferEntry {
    Text { ty: String, data: String },
    File(Root<Blob>),
}

/// Запись хранилища (Blink `DataObjectItem`): строка или, если `file` есть, файл.
#[derive(Trace)]
struct Item {
    #[no_trace]
    ty: String,
    #[no_trace]
    data: String,
    file: Member<Blob>,
}

#[derive(Trace)]
pub struct DataTransfer {
    wrapper: WrapperSlot,
    #[no_trace]
    kind: DataTransferKind,
    #[no_trace]
    access: Cell<DataTransferAccess>,
    #[no_trace]
    drop_effect: GcCell<String>,
    #[no_trace]
    effect_allowed: GcCell<String>,
    items: MemberVec<Item>,
    /// Один объект: пересобирается при смене записей.
    files: Member<FileList>,
    /// Записи менялись после чтения `types`.
    #[no_trace]
    changed: Cell<bool>,
}

impl Wrappable for DataTransfer {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "DataTransfer"
    }
}

#[derive(Trace)]
pub struct DataTransferItemList {
    wrapper: WrapperSlot,
    owner: Member<DataTransfer>,
}

impl Wrappable for DataTransferItemList {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "DataTransferItemList"
    }
}

#[derive(Trace)]
pub struct DataTransferItem {
    wrapper: WrapperSlot,
    owner: Member<DataTransfer>,
    /// Живёт и после удаления из списка.
    item: Member<Item>,
}

impl Wrappable for DataTransferItem {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "DataTransferItem"
    }
}

/// Колбэк `getAsString` до задачи.
#[derive(Trace)]
struct StringCallback {
    cb: TracedRef,
}

/// Blink `NormalizeType`: `text` и `text/plain;…` — `text/plain`, `url` — `text/uri-list` (тогда второе — `true`).
fn normalize(ty: &str) -> (String, bool) {
    let t = ty.trim_matches(is_space_or_newline).to_ascii_lowercase();
    if t == "text" || t.starts_with("text/plain;") {
        return (PLAIN.into(), false);
    }
    if t == "url" { (URI_LIST.into(), true) } else { (t, false) }
}

/// Blink `ConvertURIListToURL`: первая верная ссылка списка, строки с `#` — комментарии.
fn first_url(list: &str) -> String {
    list.split('\n')
        .map(|l| l.trim_matches(is_space_or_newline))
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(untra_url::Url::parse)
        .find(untra_url::Url::is_valid)
        .map_or_else(String::new, |u| u.as_str().to_string())
}

/// Значения `effectAllowed` (Blink `ConvertEffectAllowedToDragOperationsMask`).
const EFFECTS: [&str; 9] = ["uninitialized", "none", "copy", "link", "move", "copyLink", "copyMove", "linkMove", "all"];

impl DataTransfer {
    /// Объект для события. Записи добавляет движок: [`Self::put_text`], [`Self::put_file`].
    pub fn create<'s>(cx: &mut Scope<'s, '_>, kind: DataTransferKind, access: DataTransferAccess) -> Gc<'s, DataTransfer> {
        Self::make(cx, kind, access, "", "uninitialized")
    }

    fn make<'s>(cx: &mut Scope<'s, '_>, kind: DataTransferKind, access: DataTransferAccess, drop: &str, allowed: &str) -> Gc<'s, DataTransfer> {
        let files = FileList::new(cx, &[]);
        let d = Gc::new(
            cx,
            DataTransfer {
                wrapper: WrapperSlot::new(),
                kind,
                access: Cell::new(access),
                drop_effect: GcCell::new(drop.into()),
                effect_allowed: GcCell::new(allowed.into()),
                items: MemberVec::new(),
                files: Member::empty(),
                changed: Cell::new(true),
            },
        );
        d.files.set(cx, Some(files));
        d
    }

    /// Смена режима (Blink `SetAccessPolicy`); закрытый остаётся закрытым.
    pub fn set_access(&self, access: DataTransferAccess) {
        if self.access.get() != DataTransferAccess::Numb {
            self.access.set(access);
        }
    }

    pub fn access(&self) -> DataTransferAccess {
        self.access.get()
    }

    /// Строка `data` типа `ty` (MIME, строчными) вместо прежней; режим доступа не проверяется.
    pub fn put_text(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, ty: &str, data: &str) {
        Self::clear_text(this, cx, ty);
        Self::add_text(this, cx, ty.into(), data.into());
    }

    /// Файл в конец списка; режим доступа не проверяется.
    pub fn put_file(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, file: Gc<'_, Blob>) {
        Self::add_file(this, cx, file);
    }

    /// Записи по порядку; режим доступа не проверяется (запись в буфер обмена после `copy`).
    pub fn entries(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> Vec<DataTransferEntry> {
        let mut out = Vec::new();
        for n in 0..this.items.len(cx) {
            let Some(i) = this.items.get(cx, n) else { continue };
            out.push(match i.file.get(cx) {
                Some(f) => DataTransferEntry::File(Root::new(f)),
                None => DataTransferEntry::Text { ty: i.ty.clone(), data: i.data.clone() },
            });
        }
        out
    }

    /// Место строки типа `ty` (она одна).
    fn find(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, ty: &str) -> Option<usize> {
        (0..this.items.len(cx)).find(|&n| this.items.get(cx, n).is_some_and(|i| i.ty == ty && i.file.get(cx).is_none()))
    }

    /// `None` — строка этого типа уже есть.
    fn add_text<'s>(this: Gc<'_, Self>, cx: &mut Scope<'s, '_>, ty: String, data: String) -> Option<Gc<'s, Item>> {
        if Self::find(this, cx, &ty).is_some() {
            return None;
        }
        let item = Gc::new(cx, Item { ty, data, file: Member::empty() });
        Some(Self::push(this, cx, item))
    }

    fn add_file<'s>(this: Gc<'_, Self>, cx: &mut Scope<'s, '_>, file: Gc<'_, Blob>) -> Gc<'s, Item> {
        let item = Gc::new(cx, Item { ty: file.content_type().to_string(), data: String::new(), file: Member::empty() });
        item.file.set(cx, Some(file));
        Self::push(this, cx, item)
    }

    fn push<'s>(this: Gc<'_, Self>, cx: &mut Scope<'s, '_>, item: Gc<'s, Item>) -> Gc<'s, Item> {
        this.items.push(cx, item);
        Self::items_changed(this, cx);
        item
    }

    fn clear_text(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, ty: &str) {
        if let Some(i) = Self::find(this, cx, ty) {
            this.items.remove(cx, i);
            Self::items_changed(this, cx);
        }
    }

    /// Убирает записи: все или (`text_only`) только строки.
    fn clear_items(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, text_only: bool) {
        let before = this.items.len(cx);
        for i in (0..before).rev() {
            if !text_only || this.items.get(cx, i).is_some_and(|x| x.file.get(cx).is_none()) {
                this.items.remove(cx, i);
            }
        }
        if this.items.len(cx) != before {
            Self::items_changed(this, cx);
        }
    }

    /// Blink `OnItemListChanged`: тот же `FileList` собирается заново.
    fn items_changed(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) {
        this.changed.set(true);
        let Some(files) = this.files.get(cx) else { return };
        FileList::clear(files, cx);
        if this.access.get().data() {
            for n in 0..this.items.len(cx) {
                if let Some(f) = this.items.get(cx, n).and_then(|i| i.file.get(cx)) {
                    FileList::push(files, cx, f);
                }
            }
        }
    }
}

impl DataTransferMethods<Dom> for DataTransfer {
    fn constructor<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        Ok(Self::make(cx, DataTransferKind::CopyAndPaste, DataTransferAccess::Writable, "none", "none"))
    }

    /// Пустое — ещё не задано (Blink `DropEffectIsInitialized`), странице — `none`.
    fn drop_effect<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        let effect = this.drop_effect.get(cx);
        if effect.is_empty() { "none".into() } else { effect }
    }

    /// Меняется при любом режиме доступа.
    fn set_drop_effect<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        if this.kind == DataTransferKind::DragAndDrop && matches!(value.as_str(), "none" | "copy" | "link" | "move") {
            this.drop_effect.set(cx, value);
        }
    }

    fn effect_allowed<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.effect_allowed.get(cx)
    }

    fn set_effect_allowed<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        if this.kind == DataTransferKind::DragAndDrop
            && this.access.get() == DataTransferAccess::Writable
            && EFFECTS.contains(&value.as_str())
        {
            this.effect_allowed.set(cx, value);
        }
    }

    /// Blink: новая обёртка над теми же записями при каждом чтении.
    fn items<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, DataTransferItemList> {
        let l = Gc::new(cx, DataTransferItemList { wrapper: WrapperSlot::new(), owner: Member::empty() });
        l.owner.set(cx, Some(this));
        l
    }

    /// Картинка перетаскивания странице не видна, а перетаскивания движок не начинает.
    fn set_drag_image<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>, _image: Gc<'s, crate::node::Node>, _x: i32, _y: i32) {}

    fn types<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        if !this.access.get().types() {
            return Vec::new();
        }
        this.changed.set(false);
        let count = this.items.len(cx);
        let mut out: Vec<String> =
            (0..count).filter_map(|n| this.items.get(cx, n)).filter(|i| i.file.get(cx).is_none()).map(|i| i.ty.clone()).collect();
        if out.len() != count {
            out.push("Files".into());
        }
        out
    }

    fn has_data_store_item_list_changed<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        this.changed.get() || !this.access.get().types()
    }

    fn get_data_<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, format: String) -> String {
        if !this.access.get().data() {
            return String::new();
        }
        let (ty, url) = normalize(&format);
        let data = Self::find(this, cx, &ty).and_then(|i| this.items.get(cx, i)).map(|i| i.data.clone()).unwrap_or_default();
        if url { first_url(&data) } else { data }
    }

    fn set_data_<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, format: String, data: String) {
        if this.access.get() == DataTransferAccess::Writable {
            Self::put_text(this, cx, &normalize(&format).0, &data);
        }
    }

    /// Без типа — все строки: файлы остаются.
    fn clear_data<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, format: Option<String>) {
        if this.access.get() != DataTransferAccess::Writable {
            return;
        }
        match format {
            Some(f) => Self::clear_text(this, cx, &normalize(&f).0),
            None => Self::clear_items(this, cx, true),
        }
    }

    /// Выданный раньше список пустеет здесь, а не при закрытии (Blink `DataTransfer::files`).
    fn files<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, FileList> {
        let files = this.files.get(cx).expect("список файлов DataTransfer");
        if !this.access.get().data() {
            FileList::clear(files, cx);
        }
        files
    }
}

impl DataTransferItemList {
    fn owner<'s>(this: Gc<'_, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, DataTransfer> {
        this.owner.get(cx).expect("DataTransfer списка")
    }

    fn wrap<'s>(cx: &mut Scope<'s, '_>, owner: Gc<'s, DataTransfer>, item: Gc<'s, Item>) -> Gc<'s, DataTransferItem> {
        let i = Gc::new(cx, DataTransferItem { wrapper: WrapperSlot::new(), owner: Member::empty(), item: Member::empty() });
        i.owner.set(cx, Some(owner));
        i.item.set(cx, Some(item));
        i
    }
}

impl DataTransferItemListMethods<Dom> for DataTransferItemList {
    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        let d = Self::owner(this, cx);
        if d.access.get().types() { u32::try_from(d.items.len(cx)).unwrap_or(u32::MAX) } else { 0 }
    }

    fn indexed_get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<Gc<'s, DataTransferItem>> {
        let d = Self::owner(this, cx);
        if !d.access.get().types() {
            return None;
        }
        let item = d.items.get(cx, index as usize)?;
        Some(Self::wrap(cx, d, item))
    }

    /// Тип — как передан, без приведения (Blink `DataObjectItem::CreateFromString`).
    fn add<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, data: String, ty: String) -> Fallible<Option<Gc<'s, DataTransferItem>>> {
        let d = Self::owner(this, cx);
        if d.access.get() != DataTransferAccess::Writable {
            return Ok(None);
        }
        match DataTransfer::add_text(d, cx, ty.clone(), data) {
            Some(i) => Ok(Some(Self::wrap(cx, d, i))),
            None => Err(Error::Dom { name: "NotSupportedError", message: format!("An item already exists for type '{ty}'.") }),
        }
    }

    fn add_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, file: Gc<'s, Blob>) -> Option<Gc<'s, DataTransferItem>> {
        let d = Self::owner(this, cx);
        if d.access.get() != DataTransferAccess::Writable {
            return None;
        }
        let i = DataTransfer::add_file(d, cx, file);
        Some(Self::wrap(cx, d, i))
    }

    fn remove<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Fallible<()> {
        let d = Self::owner(this, cx);
        if d.access.get() != DataTransferAccess::Writable {
            return Err(Error::Dom { name: "InvalidStateError", message: "The list is not writable.".into() });
        }
        if (index as usize) < d.items.len(cx) {
            d.items.remove(cx, index as usize);
            DataTransfer::items_changed(d, cx);
        }
        Ok(())
    }

    fn clear<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let d = Self::owner(this, cx);
        if d.access.get() == DataTransferAccess::Writable {
            DataTransfer::clear_items(d, cx, false);
        }
    }
}

impl DataTransferItem {
    fn parts<'s>(this: Gc<'_, Self>, cx: &mut Scope<'s, '_>) -> (DataTransferAccess, Gc<'s, Item>) {
        let access = this.owner.get(cx).expect("DataTransfer записи").access.get();
        (access, this.item.get(cx).expect("запись"))
    }
}

impl DataTransferItemMethods<Dom> for DataTransferItem {
    fn kind<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        let (access, item) = Self::parts(this, cx);
        match item.file.get(cx) {
            _ if !access.types() => String::new(),
            Some(_) => "file".into(),
            None => "string".into(),
        }
    }

    fn type_<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        let (access, item) = Self::parts(this, cx);
        if access.types() { item.ty.clone() } else { String::new() }
    }

    /// Строка берётся сейчас, колбэк — задачей: закрытие объекта ему не мешает.
    fn get_as_string<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, callback: Option<JsFunction<'s>>) {
        let (access, item) = Self::parts(this, cx);
        let Some(callback) = callback.filter(|_| access.data() && item.file.get(cx).is_none()) else { return };
        let holder = Gc::new(cx, StringCallback { cb: TracedRef::empty() });
        holder.cb.set(cx, Some(callback.into()));
        let (holder, data) = (Root::new(holder), item.data.clone());
        post_task(cx, TaskSource::UserInteraction, move |cx| {
            let h = holder.get(cx);
            let Some(f) = h.cb.get(cx).and_then(|v| v.as_function()) else { return Ok(()) };
            let (undef, arg) = (JsValue::undefined(cx), JsValue::string(cx, &data));
            f.call(cx, undef, &[arg]).map(|_| ())
        });
    }

    fn get_as_file<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Blob>> {
        let (access, item) = Self::parts(this, cx);
        if access.data() { item.file.get(cx) } else { None }
    }
}
