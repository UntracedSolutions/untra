//! `FormData` (XHR §5): список записей «имя — значение»; значение — строка или
//! `File` (`Blob` становится `File` при вставке, XHR «create an entry»).

use crate::{Blob, BlobReadError};
use untra_bindings::{DomTypes, FileOrString, FormDataMethods};
use untra_js::{Fallible, Gc, GcCell, Member, MemberVec, Root, Scope, Trace, Wrappable, WrapperSlot};

/// Запись: имя и значение — строка или `File` (тогда `text` — `None`).
#[derive(Trace)]
struct Entry {
    #[no_trace]
    name: String,
    #[no_trace]
    text: GcCell<Option<String>>,
    file: Member<Blob>,
    /// Имя файла, явно заданное в `append`/`set` (Blink `Entry::Filename`).
    #[no_trace]
    filename: GcCell<Option<String>>,
}

/// Значение записи до вставки.
enum Value<'s> {
    Text(String),
    /// `File` и явно заданное имя.
    File(Gc<'s, Blob>, Option<String>),
}

#[derive(Trace)]
pub struct FormData {
    wrapper: WrapperSlot,
    /// XHR «entry list».
    entries: MemberVec<Entry>,
}

impl Wrappable for FormData {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "FormData"
    }
}

/// Запись списка для разбора и сериализации тела (`multipart/form-data`).
pub(crate) enum FormValue {
    Text(String),
    File { name: String, content_type: String, bytes: Vec<u8> },
}

impl FormData {
    /// Пустой список.
    pub(crate) fn empty<'s>(cx: &mut Scope<'s, '_>) -> Gc<'s, FormData> {
        Gc::new(cx, FormData { wrapper: WrapperSlot::new(), entries: MemberVec::new() })
    }

    /// Запись-строка в конец списка.
    pub(crate) fn push_text(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, name: String, value: String) {
        Self::append_value(this, cx, name, Value::Text(value));
    }

    /// Запись-файл в конец списка (`file` уже `File`).
    pub(crate) fn push_file(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, name: String, file: Gc<'_, Blob>) {
        Self::append_value(this, cx, name, Value::File(file, None));
    }

    /// Дописывает записи `from` в конец `to` (файлы — те же объекты).
    pub(crate) fn copy_entries<'s>(from: Gc<'s, Self>, to: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        for i in 0..from.entries.len(cx) {
            let e = from.entries.get(cx, i).expect("запись");
            let v = match e.text.get(cx) {
                Some(s) => Value::Text(s),
                None => {
                    let filename = e.filename.get(cx);
                    Value::File(e.file.get(cx).expect("значение-файл записи"), filename)
                }
            };
            Self::append_value(to, cx, e.name.clone(), v);
        }
    }

    /// Копия списка для кодирования (Blink `EncodeMultiPartFormData`): имя файла — явно заданное, иначе
    /// `webkitRelativePath`, иначе `name`. Ошибка — у первого непрочитанного файла, с размером
    /// всех таких (в копии они пусты).
    pub(crate) fn snapshot(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> (Vec<(String, FormValue)>, Option<BlobReadError>, u64) {
        let (mut out, mut failed, mut extra) = (Vec::new(), None, 0u64);
        for i in 0..this.entries.len(cx) {
            let e = this.entries.get(cx, i).expect("запись");
            let value = match e.text.get(cx) {
                Some(s) => FormValue::Text(s),
                None => {
                    let f = e.file.get(cx).expect("значение-файл записи");
                    // `File::LastModifiedTime` снимает размер и время и здесь.
                    let own = f.file_info().map(|(n, _)| n.to_string()).unwrap_or_default();
                    let path = f.relative_path();
                    let name = e.filename.get(cx).unwrap_or_else(|| if path.is_empty() { own } else { path.to_string() });
                    let bytes = f.read().map(|b| b.into_owned()).unwrap_or_else(|e| {
                        failed.get_or_insert(e);
                        Vec::new()
                    });
                    extra = extra.wrapping_add(f.form_size()).wrapping_sub(bytes.len() as u64);
                    FormValue::File { name, content_type: f.content_type().to_string(), bytes }
                }
            };
            out.push((e.name.clone(), value));
        }
        (out, failed, extra)
    }

    fn entry<'s>(cx: &mut Scope<'s, '_>, name: String, value: Value<'_>) -> Gc<'s, Entry> {
        let e = Gc::new(cx, Entry { name, text: GcCell::new(None), file: Member::empty(), filename: GcCell::new(None) });
        Self::put(e, cx, value);
        e
    }

    fn put(e: Gc<'_, Entry>, cx: &mut Scope<'_, '_>, value: Value<'_>) {
        match value {
            Value::Text(s) => {
                e.text.set(cx, Some(s));
                e.file.set(cx, None);
                e.filename.set(cx, None);
            }
            Value::File(f, filename) => {
                e.text.set(cx, None);
                e.file.set(cx, Some(f));
                e.filename.set(cx, filename);
            }
        }
    }

    fn value_of<'s, D: DomTypes<File = Blob>>(e: Gc<'s, Entry>, cx: &mut Scope<'s, '_>) -> FileOrString<'s, D> {
        match e.text.get(cx) {
            Some(s) => FileOrString::String(s),
            None => FileOrString::File(e.file.get(cx).expect("значение-файл записи")),
        }
    }

    fn append_value(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, name: String, value: Value<'_>) {
        let e = Self::entry(cx, name, value);
        this.entries.push(cx, e);
    }

    /// XHR `set`: первая запись с именем получает значение на своём месте, остальные
    /// удаляются; нет такой — в конец.
    fn set_value(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, name: String, value: Value<'_>) {
        let n = this.entries.len(cx);
        let mut first = None;
        for i in (0..n).rev() {
            let e = this.entries.get(cx, i).expect("запись");
            if e.name == name {
                if let Some(j) = first {
                    this.entries.remove(cx, j);
                }
                first = Some(i);
            }
        }
        match first {
            Some(i) => {
                let e = this.entries.get(cx, i).expect("запись");
                Self::put(e, cx, value);
            }
            None => Self::append_value(this, cx, name, value),
        }
    }
}

/// Запись списка формы (HTML «constructing the entry list»): строка, выбранный файл либо файл без
/// выбора (поле `file` без файлов — пустой `File` без имени, `application/octet-stream`).
pub enum FormEntry {
    Text { name: String, value: String },
    File { name: String, file: Root<Blob> },
    EmptyFile { name: String },
}

/// Источник записей формы для `new FormData(form, submitter)`: тип `HTMLFormElement`
/// платформы (его знает только DOM, уровень 3). `E` — тип `HTMLElement` (отправитель).
pub trait FormEntries<E: Trace + 'static>: Trace + Sized + 'static {
    /// Записи формы по порядку дерева; `submitter` — кнопка отправки (ошибки проверки
    /// отправителя — исключения конструктора).
    fn entry_list<'s>(
        form: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        submitter: Option<Gc<'s, E>>,
    ) -> Fallible<Vec<FormEntry>>;

    /// HTML «fire a formdata event»: `formdata` у формы с этим `FormData`; обработчики
    /// могут менять список.
    fn fire_formdata<'s>(form: Gc<'s, Self>, cx: &mut Scope<'s, '_>, data: Gc<'s, FormData>);
}

impl<D: DomTypes<Blob = Blob, File = Blob>> FormDataMethods<D> for FormData
where
    D::HTMLFormElement: FormEntries<D::HTMLElement>,
{
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        form: Option<Gc<'s, D::HTMLFormElement>>,
        submitter: Option<Gc<'s, D::HTMLElement>>,
    ) -> Fallible<Gc<'s, Self>> {
        let fd = FormData::empty(cx);
        if let Some(form) = form {
            // Спецификация: событию отдаётся новый `FormData` с тем же списком; у
            // конструируемого объекта обёртки ещё нет, поэтому событие получает отдельный
            // объект, а итоговый список копируется из него после рассылки.
            let ev = FormData::empty(cx);
            for e in <D::HTMLFormElement as FormEntries<D::HTMLElement>>::entry_list(form, cx, submitter)? {
                match e {
                    FormEntry::Text { name, value } => FormData::push_text(ev, cx, name, value),
                    FormEntry::File { name, file } => {
                        let f = file.get(cx);
                        FormData::push_file(ev, cx, name, f);
                    }
                    FormEntry::EmptyFile { name } => {
                        let b = Blob::new(cx, Vec::new(), "application/octet-stream");
                        let f = Blob::to_file(b, cx, Some(String::new()));
                        FormData::push_file(ev, cx, name, f);
                    }
                }
            }
            <D::HTMLFormElement as FormEntries<D::HTMLElement>>::fire_formdata(form, cx, ev);
            FormData::copy_entries(ev, fd, cx);
        }
        Ok(fd)
    }

    fn append<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String, value: String) {
        Self::append_value(this, cx, name, Value::Text(value));
    }

    fn append_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String, value: Gc<'s, Blob>, filename: Option<String>) {
        let f = Blob::to_file(value, cx, filename.clone());
        Self::append_value(this, cx, name, Value::File(f, filename));
    }

    fn delete<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) {
        for i in (0..this.entries.len(cx)).rev() {
            if this.entries.get(cx, i).is_some_and(|e| e.name == name) {
                this.entries.remove(cx, i);
            }
        }
    }

    fn get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Option<FileOrString<'s, D>> {
        let n = this.entries.len(cx);
        let e = (0..n).filter_map(|i| this.entries.get(cx, i)).find(|e| e.name == name)?;
        Some(Self::value_of(e, cx))
    }

    fn get_all<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Vec<FileOrString<'s, D>> {
        let n = this.entries.len(cx);
        let mut out = Vec::new();
        for i in 0..n {
            if let Some(e) = this.entries.get(cx, i).filter(|e| e.name == name) {
                out.push(Self::value_of(e, cx));
            }
        }
        out
    }

    fn has<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> bool {
        let n = this.entries.len(cx);
        (0..n).any(|i| this.entries.get(cx, i).is_some_and(|e| e.name == name))
    }

    fn set<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String, value: String) {
        Self::set_value(this, cx, name, Value::Text(value));
    }

    fn set_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String, value: Gc<'s, Blob>, filename: Option<String>) {
        let f = Blob::to_file(value, cx, filename.clone());
        Self::set_value(this, cx, name, Value::File(f, filename));
    }

    /// Живой итератор (WebIDL §3.7.10): запись номер `index` текущего списка.
    fn iter_pair<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<(String, FileOrString<'s, D>)> {
        let e = this.entries.get(cx, index as usize)?;
        Some((e.name.clone(), Self::value_of(e, cx)))
    }
}
