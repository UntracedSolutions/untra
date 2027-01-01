// Проверка доступа V8 для объектов другого происхождения (`cross_origin.rs`):
// `ObjectTemplate::SetAccessCheckCallbackAndHandler`,
// `Isolate::SetFailedAccessCheckCallbackFunction`,
// `FunctionTemplate::SetAcceptAnyReceiver` — крейт `v8` их не связывает. Как
// `console_delegate.cc` (ADR 057): заголовки V8 задают сигнатуры и раскладку
// конфигураций перехватчиков, Rust передаёт только указатели. Хендлы — указатели
// `Local` крейта `v8` (`ptr_to_local`/`local_to_ptr` его `binding.cc`).

#include "include/v8-isolate.h"
#include "include/v8-template.h"

namespace {

template <class T>
v8::Local<T> ptr_to_local(const T* ptr) {
  static_assert(sizeof(v8::Local<T>) == sizeof(T*), "");
  return *reinterpret_cast<const v8::Local<T>*>(&ptr);
}

}  // namespace

extern "C" {

// Проверка доступа и перехватчики «неудачной проверки» шаблона `self` (типы
// колбэков — как у `v8__ObjectTemplate__SetNamedPropertyHandler` и
// `v8__ObjectTemplate__SetIndexedPropertyHandler` крейта `v8`). Флаги
// перехватчиков — `kNone`, как у Blink (`interface.py`, «Cross origin properties»):
// именованный получает и символы.
void untra_set_access_check(
    const v8::ObjectTemplate* self, v8::AccessCheckCallback check,
    v8::NamedPropertyGetterCallback named_getter,
    v8::NamedPropertySetterCallbackV2 named_setter,
    v8::NamedPropertyQueryCallback named_query,
    v8::NamedPropertyDeleterCallback named_deleter,
    v8::NamedPropertyEnumeratorCallback named_enumerator,
    v8::NamedPropertyDefinerCallbackV2 named_definer,
    v8::NamedPropertyDescriptorCallback named_descriptor,
    v8::IndexedPropertyGetterCallbackV2 indexed_getter,
    v8::IndexedPropertySetterCallback indexed_setter,
    v8::IndexedPropertyDeleterCallbackV2 indexed_deleter,
    v8::IndexedPropertyEnumeratorCallback indexed_enumerator,
    v8::IndexedPropertyDefinerCallback indexed_definer,
    v8::IndexedPropertyDescriptorCallbackV2 indexed_descriptor,
    const v8::Value* data) {
  v8::Local<v8::Value> d = ptr_to_local(data);
  ptr_to_local(self)->SetAccessCheckCallbackAndHandler(
      check,
      v8::NamedPropertyHandlerConfiguration(
          named_getter, named_setter, named_query, named_deleter,
          named_enumerator, named_definer, named_descriptor, d,
          v8::PropertyHandlerFlags::kNone),
      v8::IndexedPropertyHandlerConfiguration(
          indexed_getter, indexed_setter, nullptr, indexed_deleter,
          indexed_enumerator, indexed_definer, indexed_descriptor, d,
          v8::PropertyHandlerFlags::kNone),
      d);
}

// Колбэк отказа проверки доступа изолята (там, где перехватчика нет или он не
// перехватил: `defineProperty`, `setPrototypeOf`, `in` с чужим именем).
void untra_set_failed_access_check(v8::Isolate* isolate,
                                   v8::FailedAccessCheckCallback callback) {
  isolate->SetFailedAccessCheckCallbackFunction(callback);
}

// Текущий контекст текущего изолята (хендл — в текущей области) или null:
// колбэку отказа проверки V8 его не передаёт.
const v8::Context* untra_current_context() {
  v8::Isolate* isolate = v8::Isolate::GetCurrent();
  if (isolate == nullptr) return nullptr;
  v8::Local<v8::Context> context = isolate->GetCurrentContext();
  return context.IsEmpty() ? nullptr : *context;
}

// `false` — V8 проверяет доступ к получателю вызова до колбэка (Blink
// `IDLMemberInstaller`, `FlagCrossOriginCheck::kCheck`).
void untra_accept_any_receiver(const v8::FunctionTemplate* self, bool value) {
  ptr_to_local(self)->SetAcceptAnyReceiver(value);
}

}  // extern "C"
