//! Кэш `[CachedAccessor]` (V8 `FunctionTemplate::NewWithCache`): V8 при
//! поиске свойства, чей геттер из такого шаблона и держатель — сам получатель
//! (свойства глобального объекта), перезапускает поиск по приватному ключу кэша
//! и требует там свойство данных (`CHECK` в `LookupIterator::LookupCachedProperty`
//! — аварийное завершение процесса). Поэтому ключ — только [`CacheKey`] из
//! реестра изолята, а ядро пишет значение по умолчанию под каждым
//! зарегистрированным ключом на каждый новый глобальный объект до того, как его
//! увидит JS: `WindowProxy` — глобальный прокси, прочие — `undefined`, пока клей
//! не запишет своё ([`set_cached_value`]).

use crate::wrap::registry;
use v8::{Local, PinScope};

/// Имя ключа кэша `WindowProxy` (`window`, `self`, `frames` — Blink
/// `[CachedAccessor=kWindowProxy]`): значение — глобальный прокси контекста,
/// его пишет ядро при создании контекста.
pub const CACHED_WINDOW_PROXY: &str = "untra.cached.WindowProxy";

/// Ключ кэша `[CachedAccessor]`, зарегистрированный в изоляте
/// ([`cached_accessor_key`]); другого способа получить его нет.
#[derive(Clone, Copy)]
pub struct CacheKey<'s> {
    pub(crate) key: Local<'s, v8::Private>,
}

fn private<'s>(scope: &mut PinScope<'s, '_, ()>, name: &str) -> Local<'s, v8::Private> {
    let n = v8::String::new(scope, name).expect("имя ключа кэша");
    v8::Private::for_api(scope, Some(n))
}

/// Ключ кэша по имени (`Private::ForApi`: тот же в изоляте из снимка; странице
/// не виден); имя регистрируется в изоляте. Новое имя после создания первого
/// контекста — паника: у прежних глобальных объектов значения под ним нет.
#[track_caller]
pub fn cached_accessor_key<'s>(scope: &mut PinScope<'s, '_, ()>, name: &'static str) -> CacheKey<'s> {
    let reg = registry(scope);
    if name != CACHED_WINDOW_PROXY && !reg.cache_keys.contains(&name) {
        assert!(
            !reg.contexts_made,
            "ключ кэша {name} после создания контекста: у прежних глобальных объектов значения нет"
        );
        reg.cache_keys.push(name);
    }
    CacheKey { key: private(scope, name) }
}

/// Новое значение кэша `key` на глобальном объекте `ctx` (Blink
/// `LocalWindowProxy::UpdateDocumentProperty`): клей зовёт при каждой смене
/// того, что вернул бы геттер.
pub fn set_cached_value<'s>(
    scope: &mut PinScope<'s, '_>,
    ctx: Local<'s, v8::Context>,
    key: CacheKey<'s>,
    value: Local<'s, v8::Value>,
) {
    let global = ctx.global(scope);
    global.set_private(scope, key.key, value);
}

/// Значения по умолчанию под всеми ключами изолята на глобальном объекте
/// только что созданного `ctx` (до JS). Изолят создателя снимка — только
/// отметка: символ `Private::ForApi` со случайным хешем в контексте снимка сделал
/// бы блоб неповторяемым (тест `snapshot_first_isolate`); значения пишет запуск из
/// снимка (`context_from_snapshot*`), а JS при построении такие свойства читать
/// не должен.
pub(crate) fn init_global<'s>(scope: &mut PinScope<'s, '_, ()>, ctx: Local<'s, v8::Context>) {
    registry(scope).contexts_made = true;
    if crate::snapshot::building(scope) {
        return;
    }
    let names = registry(scope).cache_keys.clone();
    let wp = private(scope, CACHED_WINDOW_PROXY);
    let s = &mut v8::ContextScope::new(scope, ctx);
    let global = ctx.global(s);
    global.set_private(s, wp, global.into());
    for name in names {
        let k = private(s, name);
        let u = v8::undefined(s);
        global.set_private(s, k, u.into());
    }
}

/// Зарегистрированные имена (снимок переносит их в изолят запуска).
pub(crate) fn names(isolate: &mut v8::Isolate) -> Vec<&'static str> {
    registry(isolate).cache_keys.clone()
}

/// Имена из снимка: ключи шаблонов снимка — те же, что у создателя.
pub(crate) fn restore(isolate: &mut v8::Isolate, names: Vec<&'static str>) {
    let reg = registry(isolate);
    for n in names {
        if !reg.cache_keys.contains(&n) {
            reg.cache_keys.push(n);
        }
    }
}
