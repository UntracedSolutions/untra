// Делегат консоли V8 (`v8::debug::ConsoleDelegate`) для журнала `console.*`
// встраивающего (`console_sink.rs`, ADR 057). Прослойка видна только V8, не
// странице: встроенные функции `console` прежние, делегат лишь передаёт вызов в
// Rust. Объект — обычный тип cppgc со смесью (`GarbageCollected` +
// `GarbageCollectedMixin`), выделяется `cppgc::MakeGarbageCollected` в куче
// cppgc изолята, как `V8Console` инспектора; раскладку объекта, таблицу
// виртуальных функций и бит начала объекта на странице задаёт компилятор и
// заголовки cppgc, а не Rust.

// Как в библиотеке (`v8/BUILD.gn`, config `features`): без первого заголовок прячет
// `debug::Script::IsWasm`, второй задаёт код `CHECK` во встраиваемых функциях.
#define V8_ENABLE_WEBASSEMBLY 1
#define V8_LOGGING_LEVEL 1

#include "include/cppgc/allocation.h"
#include "include/cppgc/garbage-collected.h"
#include "include/cppgc/visitor.h"
#include "include/v8-context.h"
#include "include/v8-cppgc.h"
#include "include/v8-debug.h"
#include "include/v8-isolate.h"
#include "include/v8-object.h"
#include "include/v8-primitive-object.h"
#include "include/v8-primitive.h"
#include "src/debug/debug-interface.h"
#include "src/handles/maybe-handles.h"

using v8::debug::ConsoleCallArguments;
using v8::debug::ConsoleContext;

// Функции V8 над кадрами ошибки. Их заголовки (`src/execution/isolate.h`,
// `src/objects/call-site-info.h`, `src/objects/shared-function-info.h`) требуют файлов
// Torque, которых в крейте `v8` нет; здесь — те же объявления (имя, доступ, сигнатура
// V8 152.2.0) без полей: объекты этих типов не создаются, код — в готовой библиотеке.
namespace v8::internal {

class Isolate {
 public:
  Handle<FixedArray> GetSimpleStackTrace(
      DirectHandle<JSReceiver> maybe_error_object);
};

class SharedFunctionInfo {
 public:
  static Handle<String> DebugName(Isolate* isolate,
                                  DirectHandle<SharedFunctionInfo> shared,
                                  AllowAllocation allow_allocation);
};

class CallSiteInfo {
 public:
  bool IsEval() const;
  static int GetLineNumber(DirectHandle<CallSiteInfo> info);
  static int GetColumnNumber(DirectHandle<CallSiteInfo> info);
  static MaybeDirectHandle<Script> GetScript(Isolate* isolate,
                                             DirectHandle<CallSiteInfo> info);
  static DirectHandle<String> GetFunctionDebugName(
      DirectHandle<CallSiteInfo> info);

  // Отладочное имя функции по коду, а не по свойству `name` её объекта.
  static Address* CodeName(Isolate* isolate, Address* info);

 private:
  Tagged<SharedFunctionInfo> GetSharedFunctionInfo() const;
};

Address* CallSiteInfo::CodeName(Isolate* isolate, Address* info) {
  const auto* self =
      reinterpret_cast<const CallSiteInfo*>(*info - kHeapObjectTag);
  // Хендл в текущей области — `Local::New` публичного API: `DebugName` может выделять.
  Address raw = self->GetSharedFunctionInfo().ptr();
  Address* on_stack = &raw;
  v8::Local<v8::Data> shared = v8::Local<v8::Data>::New(
      reinterpret_cast<v8::Isolate*>(isolate),
      *reinterpret_cast<const v8::Local<v8::Data>*>(&on_stack));
  return SharedFunctionInfo::DebugName(
             isolate,
             DirectHandle<SharedFunctionInfo>::FromSlot(
                 reinterpret_cast<Address*>(*shared)),
             AllowAllocation{true})
      .location();
}

}  // namespace v8::internal

// Номер метода — индекс в `METHODS` (`console_sink.rs`), порядок объявления
// методов `ConsoleDelegate`.
extern "C" void untra_console_call(int method, const ConsoleCallArguments* args,
                                   const ConsoleContext* console);

namespace {

class Delegate final : public cppgc::GarbageCollected<Delegate>,
                       public v8::debug::ConsoleDelegate {
 public:
  void Trace(cppgc::Visitor*) const override {}

#define UNTRA_METHOD(name, index)                                        \
  void name(const ConsoleCallArguments& args,                           \
            const ConsoleContext& console) override {                   \
    untra_console_call(index, &args, &console);                         \
  }
  UNTRA_METHOD(Debug, 0)
  UNTRA_METHOD(Error, 1)
  UNTRA_METHOD(Info, 2)
  UNTRA_METHOD(Log, 3)
  UNTRA_METHOD(Warn, 4)
  UNTRA_METHOD(Dir, 5)
  UNTRA_METHOD(DirXml, 6)
  UNTRA_METHOD(Table, 7)
  UNTRA_METHOD(Trace, 8)
  UNTRA_METHOD(Group, 9)
  UNTRA_METHOD(GroupCollapsed, 10)
  UNTRA_METHOD(GroupEnd, 11)
  UNTRA_METHOD(Clear, 12)
  UNTRA_METHOD(Count, 13)
  UNTRA_METHOD(CountReset, 14)
  UNTRA_METHOD(Assert, 15)
  UNTRA_METHOD(Profile, 16)
  UNTRA_METHOD(ProfileEnd, 17)
  UNTRA_METHOD(Time, 18)
  UNTRA_METHOD(TimeLog, 19)
  UNTRA_METHOD(TimeEnd, 20)
  UNTRA_METHOD(TimeStamp, 21)
#undef UNTRA_METHOD
};

// Слот хендла и `Local` над слотом (`v8::Local` — указатель на слот).
template <class T>
v8::internal::Address* slot(const T* ptr) {
  return reinterpret_cast<v8::internal::Address*>(const_cast<T*>(ptr));
}

template <class T>
v8::Local<T> from_slot(v8::internal::Address* ptr) {
  static_assert(sizeof(v8::Local<T>) == sizeof(ptr));
  return *reinterpret_cast<const v8::Local<T>*>(&ptr);
}

template <class T>
const T* or_null(v8::Local<T> local) {
  return local.IsEmpty() ? nullptr : *local;
}

}  // namespace

extern "C" {

// Ставит делегат изоляту (`isolate` текущий, с кучей cppgc). Прежний делегат,
// если был, остаётся мусором кучи: персистент изолята переходит на новый.
void untra_console_attach(v8::Isolate* isolate) {
  v8::CppHeap* heap = isolate->GetCppHeap();
  Delegate* delegate =
      cppgc::MakeGarbageCollected<Delegate>(heap->GetAllocationHandle());
  v8::debug::SetConsoleDelegate(isolate, delegate);
}

// Снимает делегат (пока жива куча cppgc изолята).
void untra_console_detach(v8::Isolate* isolate) {
  v8::debug::SetConsoleDelegate(isolate, nullptr);
}

// Текущий контекст изолята вызова (хендл — в `HandleScope` встроенной функции)
// или null.
const v8::Context* untra_console_context(const ConsoleCallArguments* args) {
  v8::Local<v8::Context> context = args->GetIsolate()->GetCurrentContext();
  return context.IsEmpty() ? nullptr : *context;
}

int untra_console_length(const ConsoleCallArguments* args) {
  return args->Length();
}

// Аргумент `index` (вне границ — `undefined`) в виде указателя `Local`
// крейта `v8` (`local_to_ptr` его `binding.cc`).
const v8::Value* untra_console_arg(const ConsoleCallArguments* args, int index) {
  return *(*args)[index];
}

// Номер консоли `console.context()` (0 — глобальная `console`).
int untra_console_context_id(const ConsoleContext* console) {
  return console->id();
}

// Имя консоли `console.context(name)` (`Local` крейта `v8`) или null.
const v8::String* untra_console_context_name(const ConsoleContext* console) {
  v8::Local<v8::String> name = console->name();
  return name.IsEmpty() ? nullptr : *name;
}

// Оценка размера значения в куче V8 (`v8::debug::EstimatedValueSize`, как
// `V8ConsoleMessage::m_v8Size` инспектора).
int untra_console_value_size(const v8::Value* value) {
  static_assert(sizeof(v8::Local<v8::Value>) == sizeof(const v8::Value*));
  v8::Local<v8::Value> local =
      *reinterpret_cast<const v8::Local<v8::Value>*>(&value);
  return v8::debug::EstimatedValueSize(v8::Isolate::GetCurrent(), local);
}

// Примитив обёртки (`V8ValueStringBuilder::append` инспектора: `ValueOf`
// внутреннего значения, без JS страницы) или null, если это не обёртка.
const v8::Value* untra_console_unwrap(const v8::Value* value) {
  v8::Isolate* isolate = v8::Isolate::GetCurrent();
  v8::Local<v8::Value> local =
      *reinterpret_cast<const v8::Local<v8::Value>*>(&value);
  v8::Local<v8::Value> out;
  if (local->IsBigIntObject()) {
    out = local.As<v8::BigIntObject>()->ValueOf();
  } else if (local->IsBooleanObject()) {
    out = v8::Boolean::New(isolate, local.As<v8::BooleanObject>()->ValueOf());
  } else if (local->IsNumberObject()) {
    out = v8::Number::New(isolate, local.As<v8::NumberObject>()->ValueOf());
  } else if (local->IsStringObject()) {
    out = local.As<v8::StringObject>()->ValueOf();
  } else if (local->IsSymbolObject()) {
    out = local.As<v8::SymbolObject>()->ValueOf();
  }
  return out.IsEmpty() ? nullptr : *out;
}

// `v8::Object::ObjectProtoToString` объекта в текущем контексте (читает
// `Symbol.toStringTag` — может исполнить JS страницы) или null при исключении.
const v8::String* untra_console_proto_string(const v8::Value* value) {
  v8::Isolate* isolate = v8::Isolate::GetCurrent();
  v8::Local<v8::Value> local =
      *reinterpret_cast<const v8::Local<v8::Value>*>(&value);
  v8::Local<v8::String> out;
  if (!local->IsObject() ||
      !local.As<v8::Object>()
           ->ObjectProtoToString(isolate->GetCurrentContext())
           .ToLocal(&out)) {
    return nullptr;
  }
  return *out;
}

// Текущий стек (`V8StackTraceImpl::capture` инспектора: `kDetailed` и кадры
// других происхождений) до `max` кадров (`Local` крейта `v8`) или null вне
// контекста.
const v8::StackTrace* untra_console_stack(int max) {
  v8::Isolate* isolate = v8::Isolate::GetCurrent();
  if (!isolate->InContext()) return nullptr;
  v8::Local<v8::StackTrace> trace = v8::StackTrace::CurrentStackTrace(
      isolate, max,
      static_cast<v8::StackTrace::StackTraceOptions>(
          v8::StackTrace::kDetailed |
          v8::StackTrace::kExposeFramesAcrossSecurityOrigins));
  return trace.IsEmpty() ? nullptr : *trace;
}

// Кадр ошибки (`ErrorFrame` в `console_sink.rs`): строка и столбец с 1.
struct UntraErrorFrame {
  const v8::String* name;
  const v8::String* url;
  int script_id;
  int line;
  int column;
};

// Кадры, сохранённые V8 при создании ошибки (`Isolate::GetSimpleStackTrace`), или null
// у не-объекта. Массив пуст, если стека нет или `stack` уже прочитан. Код страницы не
// исполняется: стек берётся по внутреннему символу, `prepareStackTrace` не зовётся.
const v8::FixedArray* untra_error_frames(const v8::Value* error) {
  namespace i = v8::internal;
  if (!from_slot<v8::Value>(slot(error))->IsObject()) return nullptr;
  auto* isolate = reinterpret_cast<i::Isolate*>(v8::Isolate::GetCurrent());
  i::Handle<i::FixedArray> frames = isolate->GetSimpleStackTrace(
      i::DirectHandle<i::JSReceiver>::FromSlot(slot(error)));
  return *from_slot<v8::FixedArray>(frames.location());
}

// Кадр `index` массива `untra_error_frames`; `false` — кадр встроенной функции (скрипта нет).
bool untra_error_frame(const v8::FixedArray* frames, int index,
                       UntraErrorFrame* out) {
  namespace i = v8::internal;
  auto* isolate = reinterpret_cast<i::Isolate*>(v8::Isolate::GetCurrent());
  i::Address* frame = slot(*frames->Get(index));
  auto info = i::DirectHandle<i::CallSiteInfo>::FromSlot(frame);
  i::MaybeDirectHandle<i::Script> found =
      i::CallSiteInfo::GetScript(isolate, info);
  if (found.is_null()) {
    // Скрипта нет — встроенная функция (`Array.forEach`): места у неё нет, кадр
    // пропускает вызывающий, `out` не заполнен.
    return false;
  }
  auto script = from_slot<v8::debug::Script>(
      reinterpret_cast<i::Address*>(found.ToHandleChecked().address()));
  v8::Local<v8::String> name;
  if (script->IsWasm()) {
    name = from_slot<v8::String>(reinterpret_cast<i::Address*>(
        i::CallSiteInfo::GetFunctionDebugName(info).address()));
  } else {
    name = from_slot<v8::String>(i::CallSiteInfo::CodeName(isolate, frame));
    if (name->Length() == 0 &&
        reinterpret_cast<const i::CallSiteInfo*>(*frame - i::kHeapObjectTag)
            ->IsEval()) {
      name = v8::String::NewFromUtf8Literal(v8::Isolate::GetCurrent(), "eval");
    }
  }
  v8::Local<v8::String> url;
  if (!script->SourceURL().ToLocal(&url) || url->Length() == 0) {
    if (!script->Name().ToLocal(&url)) url.Clear();
  }
  *out = {or_null(name), or_null(url), script->Id(),
          i::CallSiteInfo::GetLineNumber(info),
          i::CallSiteInfo::GetColumnNumber(info)};
  return true;
}

}  // extern "C"
