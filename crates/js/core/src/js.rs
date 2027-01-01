//! Непрозрачные хендлы значений JS для уровня 3 (ADR 014 п. 4): живут в
//! пределах области, как `Gc`; в поле GC-объекта хранятся через
//! [`crate::TracedRef`]. Преобразование в типы `v8` и обратно — только в
//! [`crate::glue`].

use crate::{AnyGc, Error, Fallible, Gc, Scope, Wrappable};
use crate::event_loop::{InJs, checkpoint};
use v8::{Local, Value};

/// Значение JS (любое).
#[derive(Clone, Copy)]
pub struct JsValue<'s>(pub(crate) Local<'s, Value>);

/// Вид значения JS ([`JsValue::kind`]): ECMAScript `typeof`, `null` отдельно.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueKind {
    Undefined,
    Null,
    Boolean,
    Number,
    BigInt,
    String,
    Symbol,
    /// Вызываемый объект (`typeof` — `function`).
    Function,
    Object,
}

impl ValueKind {
    /// Строка `typeof` (у `null` — `object`).
    pub fn type_of(self) -> &'static str {
        match self {
            ValueKind::Undefined => "undefined",
            ValueKind::Null | ValueKind::Object => "object",
            ValueKind::Boolean => "boolean",
            ValueKind::Number => "number",
            ValueKind::BigInt => "bigint",
            ValueKind::String => "string",
            ValueKind::Symbol => "symbol",
            ValueKind::Function => "function",
        }
    }
}

/// Объект JS.
#[derive(Clone, Copy)]
pub struct JsObject<'s>(pub(crate) Local<'s, v8::Object>);

/// Функция JS.
#[derive(Clone, Copy)]
pub struct JsFunction<'s>(pub(crate) Local<'s, v8::Function>);

/// Пойманное исключение: значение и место броска — сообщение V8 `TryCatch`,
/// которое V8 создаёт в момент броска (строка, столбец, имя ресурса, текст).
/// Место уровню 3 не выдаётся: его читает только
/// [`crate::event_loop::report_caught`]. Значение — [`Caught::value`].
#[derive(Clone, Copy)]
pub struct Caught<'s> {
    pub(crate) value: Local<'s, Value>,
    pub(crate) message: Option<Local<'s, v8::Message>>,
}

impl<'s> Caught<'s> {
    /// Брошенное значение (`undefined`, если исполнение прервано без
    /// исключения).
    pub fn value(self) -> JsValue<'s> {
        JsValue(self.value)
    }
}

impl<'s> JsValue<'s> {
    /// `undefined`.
    pub fn undefined(cx: &mut Scope<'s, '_>) -> Self {
        JsValue(v8::undefined(cx.pin()).into())
    }

    /// `null`.
    pub fn null(cx: &mut Scope<'s, '_>) -> Self {
        JsValue(v8::null(cx.pin()).into())
    }

    pub fn as_object(self) -> Option<JsObject<'s>> {
        self.0.try_into().ok().map(JsObject)
    }

    pub fn as_function(self) -> Option<JsFunction<'s>> {
        self.0.try_into().ok().map(JsFunction)
    }

    pub fn is_undefined(self) -> bool {
        self.0.is_undefined()
    }

    pub fn is_null(self) -> bool {
        self.0.is_null()
    }

    /// Строка JS (слишком длинная для V8 — пустая строка).
    pub fn string(cx: &mut Scope<'s, '_>, s: &str) -> Self {
        let p = cx.pin();
        match v8::String::new(p, s) {
            Some(s) => JsValue(s.into()),
            None => JsValue(v8::String::empty(p).into()),
        }
    }

    /// Строка JS из единиц UTF-16 как есть (одиночные суррогаты сохраняются; слишком
    /// длинная для V8 — пустая строка).
    pub fn string_utf16(cx: &mut Scope<'s, '_>, s: &[u16]) -> Self {
        let p = cx.pin();
        match v8::String::new_from_two_byte(p, s, v8::NewStringType::Normal) {
            Some(s) => JsValue(s.into()),
            None => JsValue(v8::String::empty(p).into()),
        }
    }

    /// Число JS.
    pub fn number(cx: &mut Scope<'s, '_>, x: f64) -> Self {
        JsValue(v8::Number::new(cx.pin(), x).into())
    }

    /// Примитив `boolean` JS (`v8::Boolean::New`): код страницы не исполняется.
    pub fn boolean(cx: &mut Scope<'s, '_>, b: bool) -> Self {
        JsValue(v8::Boolean::new(cx.pin(), b).into())
    }

    /// ECMAScript `ToObject(value)` (V8 `Value::ToObject`): объект — он сам,
    /// примитив — объект-обёртка текущего контекста (`Number`, `String`, …);
    /// `undefined` и `null` — `TypeError` текущего контекста как `Err`
    /// (`undefined`, если исполнение прервано без исключения). Код страницы не
    /// исполняется, контрольной точки нет.
    pub fn to_object(self, cx: &mut Scope<'s, '_>) -> Result<JsObject<'s>, JsValue<'s>> {
        if let Ok(o) = Local::<v8::Object>::try_from(self.0) {
            return Ok(JsObject(o));
        }
        let _js = InJs::enter();
        let s = cx.pin();
        v8::tc_scope!(let tc, s);
        match self.0.to_object(tc) {
            Some(o) => Ok(JsObject(o)),
            None => Err(JsValue(tc.exception().unwrap_or_else(|| v8::undefined(tc).into()))),
        }
    }

    /// Объект реализации за значением без имени типа: то же, что
    /// [`JsValue::downcast`] (обёртка или глобальный объект, привязанный
    /// `bind_global`; прокси, обычный объект, примитив — `None`), но тип
    /// проверяется позже ([`AnyGc::downcast`]). Код страницы не исполняется.
    pub fn as_any_gc(self, cx: &mut Scope<'s, '_>) -> Option<AnyGc<'s>> {
        let o: Local<'s, v8::Object> = self.0.try_into().ok()?;
        crate::wrap::unwrap_any(cx.pin(), o)
    }

    /// Свой промис агента за значением: промис, созданный [`JsPromise::new`]
    /// (отметка — закрытый символ V8 на промисе, странице не виден), — его
    /// резолвер; иной промис (страницы, `ScriptPromise::resolved`, прокси над
    /// своим) и не промис — `None`: исполнить чужой промис уровень 3 не может.
    /// Код страницы не исполняется.
    pub fn as_own_promise(self, cx: &mut Scope<'s, '_>) -> Option<JsPromise<'s>> {
        if !self.0.is_promise() {
            return None;
        }
        let o: Local<'s, v8::Object> = self.0.try_into().ok()?;
        let s = cx.pin();
        let key = own_promise_key(s)?;
        if !o.has_private(s, key).unwrap_or(false) {
            return None;
        }
        JsPromise::from_stored(self)
    }

    /// Значение примитива `boolean` (без `ToBoolean`): не `boolean` — `None`.
    pub fn as_bool(self) -> Option<bool> {
        if self.0.is_true() {
            Some(true)
        } else if self.0.is_false() {
            Some(false)
        } else {
            None
        }
    }

    /// `String(value)`; исключение при преобразовании ловится (пустая строка).
    pub fn to_string_lossy(self, cx: &mut Scope<'s, '_>) -> String {
        let r = {
            let _js = InJs::enter();
            let s = cx.pin();
            v8::tc_scope!(let tc, s);
            self.0.to_rust_string_lossy(tc)
        };
        checkpoint(cx.pin());
        r
    }

    /// Вид значения — ECMAScript `typeof` (V8 `TypeOf`), `null` отдельно.
    /// Код страницы не исполняется (прокси — объект или функция по цели).
    pub fn kind(self, cx: &mut Scope<'s, '_>) -> ValueKind {
        if self.0.is_null() {
            return ValueKind::Null;
        }
        let s = cx.pin();
        let t = self.0.type_of(s).to_rust_string_lossy(s);
        match t.as_str() {
            "undefined" => ValueKind::Undefined,
            "boolean" => ValueKind::Boolean,
            "number" => ValueKind::Number,
            "bigint" => ValueKind::BigInt,
            "string" => ValueKind::String,
            "symbol" => ValueKind::Symbol,
            "function" => ValueKind::Function,
            _ => ValueKind::Object,
        }
    }

    /// ECMAScript `ToString(value)`: `toString`/`valueOf`/`@@toPrimitive`
    /// объекта исполняются; `Symbol` — `TypeError` (`Cannot convert a Symbol
    /// value to a string`). Исключение ловится под `TryCatch` и возвращается
    /// как `Err` (`undefined`, если исполнение прервано без исключения); затем
    /// контрольная точка микрозадач. Одиночные суррогаты — U+FFFD (строка Rust).
    pub fn to_string(self, cx: &mut Scope<'s, '_>) -> Result<String, JsValue<'s>> {
        let r = {
            let _js = InJs::enter();
            let s = cx.pin();
            v8::tc_scope!(let tc, s);
            match self.0.to_string(tc) {
                Some(v) => Ok(v.to_rust_string_lossy(tc)),
                None => Err(JsValue(tc.exception().unwrap_or_else(|| v8::undefined(tc).into()))),
            }
        };
        checkpoint(cx.pin());
        r
    }

    /// [`JsValue::to_string`] без потери: кодовые единицы UTF-16 строки как есть,
    /// одиночные суррогаты сохраняются (WebIDL `DOMString` до `USVString`-замены:
    /// например, `TextEncoderStream` откладывает старший суррогат на границе
    /// кусков). Исключение, прерывание и контрольная точка — как у `to_string`.
    pub fn to_string_utf16(self, cx: &mut Scope<'s, '_>) -> Result<Vec<u16>, JsValue<'s>> {
        let r = {
            let _js = InJs::enter();
            let s = cx.pin();
            v8::tc_scope!(let tc, s);
            match self.0.to_string(tc) {
                Some(v) => {
                    let mut buf = vec![0u16; v.length()];
                    v.write_v2(tc, 0, &mut buf, v8::WriteFlags::empty());
                    Ok(buf)
                }
                None => Err(JsValue(tc.exception().unwrap_or_else(|| v8::undefined(tc).into()))),
            }
        };
        checkpoint(cx.pin());
        r
    }

    /// ECMAScript `JSON.parse(text)` средствами V8 (`v8::JSON::Parse`), а не
    /// через `JSON` глобального объекта: подмена `JSON`/`JSON.parse` страницей
    /// не действует. Объекты и массивы — текущего контекста. Ошибка разбора —
    /// `SyntaxError` текущего контекста как `Err` (`undefined`, если исполнение
    /// прервано или текст не помещается в строку V8 без исключения). Код
    /// страницы не исполняется.
    pub fn parse_json(cx: &mut Scope<'s, '_>, text: &str) -> Result<Self, JsValue<'s>> {
        let _js = InJs::enter();
        let s = cx.pin();
        v8::tc_scope!(let tc, s);
        let parsed = v8::String::new(tc, text).and_then(|t| v8::json::parse(tc, t));
        match parsed {
            Some(v) => Ok(JsValue(v)),
            None => Err(JsValue(tc.exception().unwrap_or_else(|| v8::undefined(tc).into()))),
        }
    }

    /// ECMAScript `JSON.stringify(value)` средствами V8 (`v8::JSON::Stringify`),
    /// а не через `JSON` глобального объекта. `toJSON`, геттеры и ловушки прокси
    /// исполняются (по спецификации — часть алгоритма); `Ok(None)` — результат
    /// `undefined` (`undefined`, функция, символ); исключение (`BigInt`, цикл,
    /// исключение `toJSON`) — `Err` (`undefined`, если исполнение прервано без
    /// исключения); затем контрольная точка микрозадач.
    pub fn to_json(self, cx: &mut Scope<'s, '_>) -> Result<Option<String>, JsValue<'s>> {
        let r = {
            let _js = InJs::enter();
            let s = cx.pin();
            v8::tc_scope!(let tc, s);
            match v8::json::stringify(tc, self.0) {
                // `v8::JSON::Stringify` отдаёт `ToString` результата: у `undefined` —
                // строка `undefined`, которой текст JSON быть не может.
                Some(v) => {
                    let text = v.to_rust_string_lossy(tc);
                    Ok((text != "undefined").then_some(text))
                }
                None => match tc.exception() {
                    Some(e) => Err(JsValue(e)),
                    None if tc.has_terminated() => Err(JsValue(v8::undefined(tc).into())),
                    None => Ok(None),
                },
            }
        };
        checkpoint(cx.pin());
        r
    }

    /// Объект реализации за значением: объект платформы (обёртка, созданная
    /// по шаблону интерфейса для объекта кучи, или глобальный объект,
    /// привязанный `bind_global`), тип Rust которого — `T` (проверка по
    /// `TypeId`). Не объект, обычный объект (в том числе с прототипом
    /// интерфейса: `Object.setPrototypeOf({}, Blob.prototype)`, `Object.create`),
    /// прокси (даже над объектом платформы — как `V8T::HasInstance` Blink),
    /// пустой экземпляр без объекта реализации, объект другого типа — `None`.
    /// Обёртка любого контекста изолята подходит. Код страницы не исполняется.
    /// Интерфейс внутри общего типа Rust (все узлы — один тип) различает
    /// `Wrappable::interface_name`; с наследованием IDL — `untra_bindings::downcast_interface`.
    pub fn downcast<T: Wrappable>(self, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, T>> {
        let o: Local<'s, v8::Object> = self.0.try_into().ok()?;
        crate::wrap::unwrap_any(cx.pin(), o)?.downcast::<T>()
    }

    /// ECMAScript `ToNumber(value)`: `valueOf`/`toString`/`@@toPrimitive`
    /// объекта исполняются; `BigInt` и `Symbol` — `TypeError`. Исключение
    /// ловится под `TryCatch` и возвращается как `Err` (`undefined`, если
    /// исполнение прервано без исключения); затем контрольная точка
    /// микрозадач, как у [`JsValue::to_string_lossy`].
    pub fn to_number(self, cx: &mut Scope<'s, '_>) -> Result<f64, JsValue<'s>> {
        let r = {
            let _js = InJs::enter();
            let s = cx.pin();
            v8::tc_scope!(let tc, s);
            match self.0.number_value(tc) {
                Some(n) => Ok(n),
                None => Err(JsValue(tc.exception().unwrap_or_else(|| v8::undefined(tc).into()))),
            }
        };
        checkpoint(cx.pin());
        r
    }
}

impl<'s> JsObject<'s> {
    /// `obj[key]` под `TryCatch`, как [`JsFunction::call`]: исключение
    /// (геттер, прокси) ловится и возвращается как `Err` (`undefined`, если
    /// исполнение прервано без исключения или ключ не помещается в строку V8).
    pub fn get(self, cx: &mut Scope<'s, '_>, key: &str) -> Result<JsValue<'s>, JsValue<'s>> {
        self.get_caught(cx, key).map_err(Caught::value)
    }

    /// [`JsObject::get`] с местом броска: `Err` — [`Caught`] для
    /// [`crate::event_loop::report_caught`].
    pub fn get_caught(self, cx: &mut Scope<'s, '_>, key: &str) -> Result<JsValue<'s>, Caught<'s>> {
        let r = self.get_inner(cx, key);
        checkpoint(cx.pin());
        r
    }

    fn get_inner(self, cx: &mut Scope<'s, '_>, key: &str) -> Result<JsValue<'s>, Caught<'s>> {
        let _js = InJs::enter();
        let s = cx.pin();
        v8::tc_scope!(let tc, s);
        let Some(k) = v8::String::new(tc, key) else {
            return Err(Caught {
                value: v8::undefined(tc).into(),
                message: None,
            });
        };
        match self.0.get(tc, k.into()) {
            Some(v) => Ok(JsValue(v)),
            None => Err(Caught {
                value: tc.exception().unwrap_or_else(|| v8::undefined(tc).into()),
                message: tc.message(),
            }),
        }
    }

    /// ECMAScript `CreateDataProperty(obj, key, value)`: собственное свойство
    /// данных (`writable`, `enumerable`, `configurable`); `Ok(false)` — не
    /// определено (неконфигурируемое, нерасширяемый объект), не бросает.
    /// Исключение (ловушка прокси) ловится, как у [`JsObject::get`], и
    /// возвращается как `Err` (`undefined`, если исполнение прервано без
    /// исключения или ключ не помещается в строку V8).
    pub fn create_data_property(
        self,
        cx: &mut Scope<'s, '_>,
        key: &str,
        value: JsValue<'s>,
    ) -> Result<bool, JsValue<'s>> {
        let r = {
            let _js = InJs::enter();
            let s = cx.pin();
            v8::tc_scope!(let tc, s);
            match v8::String::new(tc, key) {
                None => Err(JsValue(v8::undefined(tc).into())),
                Some(k) => match self.0.create_data_property(tc, k.into(), value.0) {
                    Some(done) => Ok(done),
                    None => Err(JsValue(
                        tc.exception().unwrap_or_else(|| v8::undefined(tc).into()),
                    )),
                },
            }
        };
        checkpoint(cx.pin());
        r
    }

    pub fn as_function(self) -> Option<JsFunction<'s>> {
        JsValue::from(self).as_function()
    }

    /// Контекст создания объекта снят (`glue::detach_context`): как Blink
    /// `ScriptState::ContextIsValid` у слушателя — такой слушатель не вызывается.
    pub fn creation_context_detached(self, cx: &mut Scope<'s, '_>) -> bool {
        let s = cx.pin();
        match self.0.get_creation_context(s) {
            Some(ctx) => crate::event_loop::is_detached(s, ctx),
            None => false,
        }
    }

    /// Новый обычный объект (`OrdinaryObjectCreate(%Object.prototype%)`): код
    /// страницы не исполняется.
    pub fn object(cx: &mut Scope<'s, '_>) -> Self {
        JsObject(v8::Object::new(cx.pin()))
    }

    /// Новый массив JS из значений (`CreateArrayFromList`): код страницы не
    /// исполняется.
    pub fn array(cx: &mut Scope<'s, '_>, items: &[JsValue<'s>]) -> Self {
        let items: Vec<Local<'s, Value>> = items.iter().map(|v| v.0).collect();
        JsObject(v8::Array::new_with_elements(cx.pin(), &items).into())
    }

    /// Новый объект `Date` текущего контекста со значением времени `ms` (миллисекунды
    /// от эпохи Unix; вне диапазона ECMAScript и не конечное — `Invalid Date`): код
    /// страницы не исполняется. `None` — исполнение прервано.
    pub fn date(cx: &mut Scope<'s, '_>, ms: f64) -> Option<Self> {
        let d = v8::Date::new(cx.pin(), ms)?;
        Some(JsObject(d.into()))
    }

    /// ECMAScript `HasOwnProperty(O, P)` (V8 `Object::HasOwnProperty`; строка-индекс —
    /// индекс): у прокси исполняется ловушка `getOwnPropertyDescriptor`. Исключение
    /// ловится, как у [`JsObject::get`], и возвращается как `Err`.
    pub fn has_own_property(self, cx: &mut Scope<'s, '_>, key: &str) -> Result<bool, JsValue<'s>> {
        let r = {
            let _js = InJs::enter();
            let s = cx.pin();
            v8::tc_scope!(let tc, s);
            match v8::String::new(tc, key) {
                None => Err(JsValue(v8::undefined(tc).into())),
                Some(k) => match self.0.has_own_property(tc, k.into()) {
                    Some(has) => Ok(has),
                    None => Err(JsValue(tc.exception().unwrap_or_else(|| v8::undefined(tc).into()))),
                },
            }
        };
        checkpoint(cx.pin());
        r
    }

    /// Имена собственных перечислимых свойств-строк (индексы — строками) в порядке
    /// спецификации: V8 `Object::GetOwnPropertyNames` с фильтром по умолчанию, как Blink
    /// `GetOwnPropertyNames` (`v8_binding_for_core.cc`). Непарный суррогат — U+FFFD. У
    /// прокси исполняются ловушки `ownKeys` и `getOwnPropertyDescriptor`; их исключение — `Err`.
    pub fn own_names(self, cx: &mut Scope<'s, '_>) -> Fallible<Vec<String>> {
        let r = {
            let _js = InJs::enter();
            let s = cx.pin();
            v8::tc_scope!(let tc, s);
            let names = self.0.get_own_property_names(
                tc,
                v8::GetPropertyNamesArgs {
                    mode: v8::KeyCollectionMode::OwnOnly,
                    property_filter: v8::PropertyFilter::ONLY_ENUMERABLE | v8::PropertyFilter::SKIP_SYMBOLS,
                    index_filter: v8::IndexFilter::IncludeIndices,
                    key_conversion: v8::KeyConversionMode::ConvertToString,
                },
            );
            match names {
                Some(names) => Ok((0..names.length())
                    .filter_map(|i| names.get_index(tc, i).map(|k| k.to_rust_string_lossy(tc)))
                    .collect()),
                None => Err(JsValue(tc.exception().unwrap_or_else(|| v8::undefined(tc).into()))),
            }
        };
        checkpoint(cx.pin());
        r.map_err(|e| Error::value(cx, e))
    }

    /// Обход `@@iterator` объекта: `f` — на каждое значение по мере выдачи; `Ok(false)` —
    /// метода нет (`undefined`, `null`), `f` не вызван. Перенос Blink `ScriptIterator`
    /// (`script_iterator.cc`, `Kind::kSync`): `next` читается один раз, у результата сначала
    /// `value`, затем `done`; при ошибке (итератора или `f`) обход прекращается без вызова
    /// `return` итератора. Исполняет код страницы.
    pub fn iterate(
        self,
        cx: &mut Scope<'s, '_>,
        mut f: impl FnMut(&mut Scope<'s, '_>, JsValue<'s>) -> Fallible<()>,
    ) -> Fallible<bool> {
        let method = {
            let _js = InJs::enter();
            let s = cx.pin();
            v8::tc_scope!(let tc, s);
            let key = v8::Symbol::get_iterator(tc);
            match self.0.get(tc, key.into()) {
                Some(v) => Ok(JsValue(v)),
                None => Err(JsValue(tc.exception().unwrap_or_else(|| v8::undefined(tc).into()))),
            }
        };
        checkpoint(cx.pin());
        let method = method.map_err(|e| Error::value(cx, e))?;
        if method.is_undefined() || method.is_null() {
            return Ok(false);
        }
        let bad = |text: &str| Error::Type(text.into());
        let method = method.as_function().ok_or_else(|| bad("@@iterator must be a callable."))?;
        let iterator = method.call(cx, self.into(), &[]).map_err(|e| Error::value(cx, e))?;
        let iterator = iterator.as_object().ok_or_else(|| bad("Iterator object must be an object."))?;
        let next = iterator.get(cx, "next").map_err(|e| Error::value(cx, e))?;
        let next = next.as_function().ok_or_else(|| bad("Expected next() function on iterator."))?;
        loop {
            let step = next.call(cx, iterator.into(), &[]).map_err(|e| Error::value(cx, e))?;
            let step = step.as_object().ok_or_else(|| bad("Expected iterator.next() to return an Object."))?;
            let item = step.get(cx, "value").map_err(|e| Error::value(cx, e))?;
            let done = step.get(cx, "done").map_err(|e| Error::value(cx, e))?;
            if done.0.boolean_value(cx.pin()) {
                return Ok(true);
            }
            f(cx, item)?;
        }
    }

    /// Длина массива (V8 `Value::IsArray` и `Array::Length`, как Blink
    /// `v8_binding_for_modules.cc`): не массив (в том числе прокси массива) — `None`. Код
    /// страницы не исполняется.
    pub fn array_length(self) -> Option<u32> {
        let v: Local<'s, Value> = self.0.into();
        Local::<v8::Array>::try_from(v).ok().map(|a| a.length())
    }

    /// Значение времени объекта `Date` (\[\[DateValue\]\], мс от эпохи Unix; `NaN` —
    /// `Invalid Date`); не `Date` — `None`. Код страницы не исполняется (`valueOf` и
    /// `Symbol.toPrimitive` не вызываются).
    pub fn date_value(self) -> Option<f64> {
        let v: Local<'s, Value> = self.0.into();
        Local::<v8::Date>::try_from(v).ok().map(|d| d.value_of())
    }

    /// `Object.freeze(obj)` (ECMAScript `SetIntegrityLevel(O, frozen)`):
    /// `Ok(true)` — заморожен. Исключение ловушки прокси (и `TypeError`, которым
    /// V8 отвечает на `false` ловушки) ловится, как у [`JsObject::get`], и
    /// возвращается как `Err` (`undefined`, если исполнение прервано без
    /// исключения).
    pub fn freeze(self, cx: &mut Scope<'s, '_>) -> Result<bool, JsValue<'s>> {
        let r = {
            let _js = InJs::enter();
            let s = cx.pin();
            v8::tc_scope!(let tc, s);
            match self.0.set_integrity_level(tc, v8::IntegrityLevel::Frozen) {
                Some(done) => Ok(done),
                None => Err(JsValue(
                    tc.exception().unwrap_or_else(|| v8::undefined(tc).into()),
                )),
            }
        };
        checkpoint(cx.pin());
        r
    }
}

impl<'s> JsFunction<'s> {
    /// Вызов `f.call(this, ...args)`. Исключение ловится и возвращается как
    /// `Err` (`undefined`, если исполнение прервано без исключения). Паника в
    /// колбэках, вызванных из JS, становится исключением на их границе
    /// (`guard`), сюда она не доходит.
    pub fn call(
        self,
        cx: &mut Scope<'s, '_>,
        this: JsValue<'s>,
        args: &[JsValue<'s>],
    ) -> Result<JsValue<'s>, JsValue<'s>> {
        self.call_caught(cx, this, args).map_err(Caught::value)
    }

    /// [`JsFunction::call`] с местом броска: `Err` — [`Caught`] для
    /// [`crate::event_loop::report_caught`] (HTML «report an exception» с
    /// местом броска, а не вызова).
    pub fn call_caught(
        self,
        cx: &mut Scope<'s, '_>,
        this: JsValue<'s>,
        args: &[JsValue<'s>],
    ) -> Result<JsValue<'s>, Caught<'s>> {
        let args: Vec<Local<'s, Value>> = args.iter().map(|a| a.0).collect();
        let r = {
            let _js = InJs::enter();
            let s = cx.pin();
            v8::tc_scope!(let tc, s);
            match self.0.call(tc, this.0, &args) {
                Some(v) => Ok(JsValue(v)),
                None => Err(Caught {
                    value: tc.exception().unwrap_or_else(|| v8::undefined(tc).into()),
                    message: tc.message(),
                }),
            }
        };
        // Стек JS опустел после вызова из нативного кода — контрольная точка
        // микрозадач (внутри вложенного вызова — ничего).
        checkpoint(cx.pin());
        r
    }
}

impl<'s> From<JsObject<'s>> for JsValue<'s> {
    fn from(o: JsObject<'s>) -> Self {
        JsValue(o.0.into())
    }
}

impl<'s> From<JsFunction<'s>> for JsValue<'s> {
    fn from(f: JsFunction<'s>) -> Self {
        JsValue(f.0.into())
    }
}

impl<'s> From<JsFunction<'s>> for JsObject<'s> {
    fn from(f: JsFunction<'s>) -> Self {
        JsObject(f.0.into())
    }
}

/// Тождество (`===` для объектов).
impl PartialEq for JsValue<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl PartialEq for JsObject<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl PartialEq for JsFunction<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl std::fmt::Debug for JsValue<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("JsValue")
    }
}

/// Промис, который исполняет агент (`v8::PromiseResolver`): уровень 3 создаёт его,
/// отдаёт странице [`JsPromise::object`] и позже — задачей цикла — исполняет или
/// отклоняет. Хранится между задачами как значение в [`crate::TracedRef`]
/// GC-объекта — в поле [`crate::TracedPromise`] (только свой промис: произвольное
/// значение страницы в `JsPromise` не превращается).
#[derive(Clone, Copy)]
pub struct JsPromise<'s>(pub(crate) Local<'s, v8::PromiseResolver>);

impl<'s> JsPromise<'s> {
    /// Новый ожидающий промис; `None` — исполнение прервано (сторож). Промис
    /// отмечен своим ([`JsValue::as_own_promise`]).
    pub fn new(cx: &mut Scope<'s, '_>) -> Option<Self> {
        let s = cx.pin();
        let r = v8::PromiseResolver::new(s)?;
        let key = own_promise_key(s)?;
        let t = v8::Boolean::new(s, true);
        r.get_promise(s).set_private(s, key, t.into())?;
        Some(JsPromise(r))
    }

    /// Сам промис.
    pub fn object(self, cx: &mut Scope<'s, '_>) -> JsObject<'s> {
        JsObject(self.0.get_promise(cx.pin()).into())
    }

    /// Исполняет промис значением (`value` — объект с `then`: его геттер и вызов —
    /// код страницы); исключение — `Err`; уже исполненный — ничего. Реакции —
    /// микрозадачи; контрольной точки здесь нет, как у Blink `ScriptPromiseResolver`
    /// (политика V8 `kScoped`): их исполнит точка в конце задачи цикла событий
    /// или после возврата верхнего колбэка ([`crate::event_loop::microtasks_scope`]).
    pub fn resolve(self, cx: &mut Scope<'s, '_>, value: JsValue<'s>) -> Result<(), JsValue<'s>> {
        self.settle(cx, value, true)
    }

    /// Отклоняет промис причиной `reason`.
    pub fn reject(self, cx: &mut Scope<'s, '_>, reason: JsValue<'s>) -> Result<(), JsValue<'s>> {
        self.settle(cx, reason, false)
    }

    fn settle(self, cx: &mut Scope<'s, '_>, v: JsValue<'s>, ok: bool) -> Result<(), JsValue<'s>> {
        // Геттер `then` значения — код страницы на стеке: внутри него точек нет.
        let _js = InJs::enter();
        let s = cx.pin();
        v8::tc_scope!(let tc, s);
        let done = if ok { self.0.resolve(tc, v.0) } else { self.0.reject(tc, v.0) };
        match done {
            Some(_) => Ok(()),
            None => Err(JsValue(tc.exception().unwrap_or_else(|| v8::undefined(tc).into()))),
        }
    }
}

impl<'s> From<JsPromise<'s>> for JsValue<'s> {
    fn from(p: JsPromise<'s>) -> Self {
        JsValue(p.0.into())
    }
}


/// Ключ отметки своего промиса: закрытый символ `Private::ForApi` (тот же в
/// изоляте из снимка), хендл — в реестре изолята. `None` — исполнение прервано.
fn own_promise_key<'s>(s: &mut v8::PinScope<'s, '_>) -> Option<Local<'s, v8::Private>> {
    if let Some(k) = crate::wrap::registry(s).own_promise.clone() {
        return Some(Local::new(s, k));
    }
    let name = v8::String::new(s, "untra.own_promise")?;
    let k = v8::Private::for_api(s, Some(name));
    let g = v8::Global::new(s, k);
    crate::wrap::registry(s).own_promise = Some(g);
    Some(k)
}

impl<'s> JsPromise<'s> {
    /// Резолвер из значения, которое положил в [`crate::TracedPromise`] сам
    /// `JsPromise` (крейт-внутреннее: `TracedPromise::get`).
    pub(crate) fn from_stored(v: JsValue<'s>) -> Option<Self> {
        if !v.0.is_promise() {
            return None;
        }
        let o: Local<'s, v8::Object> = v.0.try_into().ok()?;
        // SAFETY: значение — промис (`is_promise`); `v8::PromiseResolver` в V8 — тот
        // же объект `JSPromise` (`PromiseResolver::Cast` проверяет `IsJSPromise`).
        Some(JsPromise(unsafe { Local::<v8::PromiseResolver>::cast_unchecked(o) }))
    }
}
