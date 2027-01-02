// Экспорты V8 (`V8_EXPORT`), которые крейт `v8` 152.2.0 не связывает, — через
// `extern "C"`, как `access_check.cc` (ADR 057, раздел «Экспорты V8 без
// искажённых имён»): имя символа, соглашение о вызове и возврат `Local<T>`
// (`V8_TRIVIAL_ABI`: в Itanium и MS ABI по-разному) задаёт компилятор по
// заголовкам V8, а не имя Itanium в Rust. Хендлы — указатели `Local` крейта `v8`
// (`ptr_to_local`/`local_to_ptr` его `support.h`), пустой хендл — null.

#include <cstddef>
#include <cstdint>
#include <memory>

#include "cppgc/internal/caged-heap.h"
#include "cppgc/internal/member-storage.h"
#include "include/v8-context.h"
#include "include/v8-internal.h"
#include "include/v8-isolate.h"
#include "include/v8-message.h"
#include "include/v8-platform.h"
#include "include/v8-primitive.h"
#include "include/v8-template.h"

namespace {

template <class T>
v8::Local<T> ptr_to_local(const T* ptr) {
  static_assert(sizeof(v8::Local<T>) == sizeof(T*), "");
  return *reinterpret_cast<const v8::Local<T>*>(&ptr);
}

template <class T>
const T* local_to_ptr(v8::Local<T> local) {
  return local.IsEmpty() ? nullptr : *local;
}

// Фоновая задача платформы с телом Rust (`fpu.rs`: FPCR потоков пула).
class FnTask final : public v8::Task {
 public:
  FnTask(void (*f)(void*), void* data) : f_(f), data_(data) {}
  void Run() override { f_(data_); }

 private:
  void (*f_)(void*);
  void* data_;
};

}  // namespace

extern "C" {

// `FunctionTemplate::NewWithCache`: `signature` — null для пустой подписи.
const v8::FunctionTemplate* untra_function_template_new_with_cache(
    v8::Isolate* isolate, v8::FunctionCallback callback,
    const v8::Private* cache_property, const v8::Value* data,
    const v8::Signature* signature, int length,
    v8::SideEffectType side_effect_type) {
  return local_to_ptr(v8::FunctionTemplate::NewWithCache(
      isolate, callback, ptr_to_local(cache_property), ptr_to_local(data),
      ptr_to_local(signature), length, side_effect_type));
}

void untra_object_template_mark_as_undetectable(
    const v8::ObjectTemplate* self) {
  ptr_to_local(self)->MarkAsUndetectable();
}

// Номер скрипта сообщения; скрипта у сообщения нет — `Message::kNoScriptIdInfo`.
int untra_message_script_id(const v8::Message* self) {
  return ptr_to_local(self)->GetScriptOrigin().ScriptId();
}

void untra_context_detach_global(const v8::Context* self) {
  ptr_to_local(self)->DetachGlobal();
}

const v8::Context* untra_isolate_incumbent_context(v8::Isolate* isolate) {
  return local_to_ptr(isolate->GetIncumbentContext());
}

void untra_isolate_set_stack_limit(v8::Isolate* isolate, uintptr_t limit) {
  isolate->SetStackLimit(limit);
}

// `v8::Isolate*` приводится к `internal::Isolate*`, как в
// `PropertyCallbackInfo<T>::ShouldThrowOnError` (`v8-function-callback.h`).
bool untra_should_throw_on_error(v8::Isolate* isolate) {
  return v8::internal::ShouldThrowOnError(
      reinterpret_cast<v8::internal::Isolate*>(isolate));
}

// Окно клетки cppgc (`cage.rs`): `CagedHeapBase::g_heap_base_` и первое слово
// `CageBaseGlobal::g_base_` (база с маской окна в младших битах).
uintptr_t untra_cppgc_heap_base() {
  return cppgc::internal::CagedHeapBase::GetBase();
}

uintptr_t untra_cppgc_cage_base_global() {
  return cppgc::internal::CageBaseGlobal::Get();
}

// Пул потоков платформы (`DefaultPlatform`: `NumberOfWorkerThreads` потоков,
// созданных при её построении) и задача на нём.
int untra_platform_worker_threads(v8::Platform* platform) {
  return platform->NumberOfWorkerThreads();
}

void untra_platform_post_worker_task(v8::Platform* platform, void (*f)(void*),
                                     void* data) {
  platform->CallOnWorkerThread(std::make_unique<FnTask>(f, data));
}

// `Template::SetLazyDataProperty` (Blink `IDLMemberInstaller::
// InstallExposedConstructs` на шаблоне экземпляра глобального интерфейса).
void untra_template_set_lazy_data_property(const v8::Template* self,
                                           const v8::Name* name,
                                           v8::AccessorNameGetterCallback getter,
                                           const v8::Value* data,
                                           v8::PropertyAttribute attribute) {
  ptr_to_local(self)->SetLazyDataProperty(
      ptr_to_local(name), getter, ptr_to_local(data), attribute,
      v8::SideEffectType::kHasSideEffect, v8::SideEffectType::kHasSideEffect);
}

}  // extern "C"

// Перенумерация порядка перечисления собственных ключей глобального объекта
// (ADR 118, поправка ADR 019). Ключи `JSGlobalObject` лежат в `GlobalDictionary`,
// у каждого — `PropertyCell`, порядок перечисления — по номеру
// `PropertyDetails::dictionary_index` в ячейке. Открытого API нет, внутренние
// заголовки без сгенерированных torque не собрать: раскладка — через
// `include/v8-internal.h` (`Internals`) и сверена с V8 15.2 крейта `v8` 152.2.0
// (`objects/contexts.h`, `property-cell.tq`, `dictionary.h`, `hash-table.h`,
// `property-details.h`). Снять при V8 >= 15.7: там эти встроенные ставит
// `Genesis` на их место (ADR 118).
namespace {

using Address = v8::internal::Address;
using I = v8::internal::Internals;
constexpr int kTagged = v8::internal::kApiTaggedSize;
// Сжатие указателей — на всех целях: признак `v8_enable_pointer_compression`
// крейта `v8` в корневом `Cargo.toml` (готовая `librusty_v8_ptrcomp_*`) и
// `V8_COMPRESS_POINTERS` в `build.rs` для Linux, macOS и Windows MSVC
// (`v8_features`). В `v8-internal.h` 152 нет ветвлений по ОС и компилятору:
// раскладка та же под clang-cl; `Address` — `uintptr_t`, 64 бита и в LLP64.
static_assert(kTagged == 4, "раскладка сверена для сжатых указателей");

// `NativeContext`: слоты после заголовка `FixedArray` — `SCOPE_INFO`,
// `PREVIOUS`, `EXTENSION` (глобальный объект), `GLOBAL_PROXY`, `EMBEDDER_DATA`.
constexpr int kGlobalProxyOffset = I::kNativeContextEmbedderDataOffset - kTagged;
constexpr int kGlobalObjectOffset =
    I::kNativeContextEmbedderDataOffset - 2 * kTagged;
// `JSReceiver::properties_or_hash` — `GlobalDictionary` у `JSGlobalObject`.
constexpr int kPropertiesOffset = kTagged;
// `JSGlobalObject::global_proxy_` — после заголовка `JSSpecialObject`
// (`JSObject` и `cpp_heap_wrappable_`, как у `JSAPIObjectWithEmbedderSlots`).
constexpr int kGlobalObjectProxyOffset = I::kJSAPIObjectWithEmbedderSlotsHeaderSize;
// `RootIndex` (`roots/roots.h`, `STRONG_READ_ONLY_ROOT_LIST`; номер в
// `StaticReadOnlyRootsPointerTable` всех `static-roots-*.h` тот же):
// карты `PropertyCell`, `Map` и `GlobalDictionary`.
constexpr int kGlobalPropertyCellMapRootIndex = 19;
constexpr int kMetaMapRootIndex = 41;
constexpr int kGlobalDictionaryMapRootIndex = 62;
// Начало списка то же, что в `Internals`: `undefined`, `the_hole`, `null`,
// `true`, `false`, четыре строки `EXTRA_IMPORTANT` (первая — `empty_string`).
static_assert(I::kUndefinedValueRootIndex == 0 && I::kTheHoleValueRootIndex == 1 &&
                  I::kEmptyStringRootIndex == 5,
              "номера корней сверены с V8 15.2");
// `HashTable`: число элементов, удалённых, ёмкость; префикс `GlobalDictionary`:
// следующий номер перечисления, хеш объекта; ячейки — по одной на запись.
constexpr int kCapacityIndex = 2;
constexpr int kEntriesIndex = 5;
// `PropertyCell`: `map`, `name`, `property_details_raw` (Smi).
constexpr int kCellNameOffset = kTagged;
constexpr int kCellDetailsOffset = 2 * kTagged;
// `PropertyDetails::DictionaryStorageField`: биты 8..30.
constexpr int kIndexShift = 8;
constexpr uint32_t kIndexMask = (1u << 23) - 1;

uint32_t RawField(Address object, int offset) {
  return I::ReadRawField<uint32_t>(object, offset);
}

Address MapOf(Address object) {
  return I::ReadTaggedPointerField(object, I::kHeapObjectMapOffset);
}

int ElementOffset(int index) {
  return I::kFixedArrayHeaderSize + index * kTagged;
}

// Сортировка Шелла: `n` записей по `width` слов, ключ — первое слово.
void SortRecords(uint64_t* p, size_t n, size_t width) {
  for (size_t gap = n / 2; gap > 0; gap /= 2) {
    for (size_t i = gap; i < n; ++i) {
      uint64_t rec[2] = {p[width * i], width > 1 ? p[width * i + 1] : 0};
      size_t j = i;
      for (; j >= gap && p[width * (j - gap)] > rec[0]; j -= gap) {
        for (size_t w = 0; w < width; ++w) {
          p[width * j + w] = p[width * (j - gap) + w];
        }
      }
      for (size_t w = 0; w < width; ++w) {
        p[width * j + w] = rec[w];
      }
    }
  }
}

}  // namespace

extern "C" {

// Ключи `keys` (`n` имён — собственные ключи глобального объекта `context`,
// каждое ровно один раз) получают номера перечисления, которые у них уже есть,
// в порядке `keys`: множество номеров то же, прочие ключи и счётчик номеров
// словаря не меняются. Без исполнения JS (ленивые свойства не читаются); в куче
// V8 выделяются только внутренние копии строк-ключей, которых ещё нет. `scratch` — `4 * n` слов. Исход: 0 — готово; 1 —
// прокси контекста или глобальный объект не те; 2 — словарь не той раскладки; 3 — ключ не найден
// или найден дважды; 4 — запись словаря не `PropertyCell` (или её
// `property_details_raw` не Smi). Карты сверяются с
// корнями изолята. При ненулевом исходе ничего не записано.
int untra_global_renumber_keys(const v8::Context* context,
                               const v8::Name* const* keys, size_t n,
                               uint64_t* scratch) {
  v8::Local<v8::Context> cx = ptr_to_local(context);
  v8::Isolate* isolate = v8::Isolate::GetCurrent();
  uint64_t* pairs = scratch;
  uint64_t* cells = scratch + 2 * n;
  uint64_t* indices = scratch + 3 * n;
  // Ключи словаря — внутренние строки и символы: строку ищем по её внутренней
  // копии. Внутренние копии (хендлы) — до чтения адресов: выделение может
  // сдвинуть объекты кучи, дальше выделений нет.
  for (size_t i = 0; i < n; ++i) {
    v8::Local<v8::Name> key = ptr_to_local(keys[i]);
    if (key->IsString()) {
      key = key.As<v8::String>()->InternalizeString(isolate);
    }
    pairs[2 * i] = reinterpret_cast<uintptr_t>(local_to_ptr(key));
    pairs[2 * i + 1] = i;
    cells[i] = 0;
  }
  v8::Local<v8::Object> global_proxy = cx->Global();
  for (size_t i = 0; i < n; ++i) {
    pairs[2 * i] = v8::internal::ValueHelper::ValueAsAddress(
        reinterpret_cast<const v8::Name*>(pairs[2 * i]));
  }
  Address ctx = v8::internal::ValueHelper::ValueAsAddress(context);
  Address proxy = I::ReadTaggedPointerField(ctx, kGlobalProxyOffset);
  if (proxy != v8::internal::ValueHelper::ValueAsAddress(*global_proxy)) {
    return 1;
  }
  // Корни сверены, если все три — карты: их карта — `meta_map`.
  Address meta_map = I::GetRoot(isolate, kMetaMapRootIndex);
  Address cell_map = I::GetRoot(isolate, kGlobalPropertyCellMapRootIndex);
  Address dict_map = I::GetRoot(isolate, kGlobalDictionaryMapRootIndex);
  if (MapOf(meta_map) != meta_map || MapOf(cell_map) != meta_map ||
      MapOf(dict_map) != meta_map) {
    return 2;
  }
  // Глобальный объект контекста — `JSGlobalObject`: его карта — карта этого
  // контекста (мета-карта контекста — `map(map(context))`, она же своя карта:
  // `Factory::NewNativeContext`, `Map::BelongsToSameNativeContextAs`), и он
  // ссылается на тот же прокси.
  Address context_meta_map = MapOf(MapOf(ctx));
  Address global = I::ReadTaggedPointerField(ctx, kGlobalObjectOffset);
  if (context_meta_map == meta_map ||
      MapOf(context_meta_map) != context_meta_map ||
      !I::HasHeapObjectTag(global) ||
      MapOf(MapOf(global)) != context_meta_map ||
      I::ReadTaggedPointerField(global, kGlobalObjectProxyOffset) != proxy) {
    return 1;
  }
  Address dict = I::ReadTaggedPointerField(global, kPropertiesOffset);
  if (!I::HasHeapObjectTag(dict) || MapOf(dict) != dict_map) {
    return 2;
  }
  // Длина FixedArrayBase — сырое uint32 (не Smi), ёмкость — Smi-элемент.
  uint32_t length = RawField(dict, kTagged);
  int capacity = I::SmiValue(RawField(dict, ElementOffset(kCapacityIndex)));
  if (capacity <= 0 ||
      length != static_cast<uint32_t>(kEntriesIndex + capacity)) {
    return 2;
  }
  uint32_t undefined = static_cast<uint32_t>(
      I::GetRoot(isolate, I::kUndefinedValueRootIndex));
  uint32_t hole =
      static_cast<uint32_t>(I::GetRoot(isolate, I::kTheHoleValueRootIndex));
  SortRecords(pairs, n, 2);
  for (size_t i = 1; i < n; ++i) {
    if (pairs[2 * i] == pairs[2 * (i - 1)]) {
      return 3;
    }
  }
  for (int e = 0; e < capacity; ++e) {
    int offset = ElementOffset(kEntriesIndex + e);
    uint32_t raw = RawField(dict, offset);
    if (raw == undefined || raw == hole) {
      continue;
    }
    Address cell = I::ReadTaggedPointerField(dict, offset);
    if (!I::HasHeapObjectTag(cell) || MapOf(cell) != cell_map) {
      return 4;
    }
    Address name = I::ReadTaggedPointerField(cell, kCellNameOffset);
    size_t lo = 0;
    size_t hi = n;
    while (lo < hi) {
      size_t mid = lo + (hi - lo) / 2;
      if (pairs[2 * mid] < name) {
        lo = mid + 1;
      } else {
        hi = mid;
      }
    }
    if (lo == n || pairs[2 * lo] != name) {
      continue;
    }
    size_t at = pairs[2 * lo + 1];
    if (cells[at] != 0) {
      return 3;
    }
    cells[at] = cell;
  }
  for (size_t i = 0; i < n; ++i) {
    if (cells[i] == 0) {
      return 3;
    }
    uint32_t raw = RawField(cells[i], kCellDetailsOffset);
    if (I::HasHeapObjectTag(raw)) {
      return 4;
    }
    uint32_t details = static_cast<uint32_t>(I::SmiValue(raw));
    indices[i] = (details >> kIndexShift) & kIndexMask;
  }
  SortRecords(indices, n, 1);
  for (size_t i = 0; i < n; ++i) {
    Address cell = cells[i];
    uint32_t details = static_cast<uint32_t>(
        I::SmiValue(RawField(cell, kCellDetailsOffset)));
    details = (details & ~(kIndexMask << kIndexShift)) |
              (static_cast<uint32_t>(indices[i]) << kIndexShift);
    // `PropertyDetails::AsSmi`: 31 бит со знаком, тег Smi — младший ноль.
    *reinterpret_cast<uint32_t*>(cell - v8::internal::kHeapObjectTag +
                                 kCellDetailsOffset) = details << 1;
  }
  return 0;
}

}  // extern "C"
