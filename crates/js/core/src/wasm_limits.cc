// Предел синхронной компиляции WebAssembly на главном потоке, как у Blink
// (`v8_initializer.cc`: `WasmModuleOverride`, `WasmInstanceOverride`,
// `kWasmWireBytesLimit`): `new WebAssembly.Module` с буфером больше 8 МБ и
// `new WebAssembly.Instance` над таким модулем — `RangeError`. Колбэки изолята
// V8 (`SetWasmModuleCallback`/`SetWasmInstanceCallback`) зовутся до встроенного
// поведения; `false` — встроенное поведение идёт дальше. Странице прослойка не
// видна: функции `WebAssembly` прежние.
//
// Там же — `v8::Exception::WasmCompileError` (Blink
// `V8ThrowException::CreateWasmCompileError`): крейт `v8` его не связывает. Хендлы —
// указатели `Local` крейта `v8` (`ptr_to_local`/`local_to_ptr` его `binding.cc`).

#include "include/v8-array-buffer.h"
#include "include/v8-exception.h"
#include "include/v8-function-callback.h"
#include "include/v8-isolate.h"
#include "include/v8-primitive.h"
#include "include/v8-wasm.h"

namespace {

constexpr size_t kWasmWireBytesLimit = 1 << 23;

void ThrowRange(v8::Isolate* isolate, const char* text) {
  isolate->ThrowException(v8::Exception::RangeError(
      v8::String::NewFromUtf8(isolate, text).ToLocalChecked()));
}

bool ModuleOverride(const v8::FunctionCallbackInfo<v8::Value>& args) {
  if (args.Length() < 1) {
    return false;
  }
  v8::Local<v8::Value> source = args[0];
  if ((source->IsArrayBuffer() &&
       source.As<v8::ArrayBuffer>()->ByteLength() > kWasmWireBytesLimit) ||
      (source->IsArrayBufferView() &&
       source.As<v8::ArrayBufferView>()->ByteLength() > kWasmWireBytesLimit)) {
    ThrowRange(args.GetIsolate(),
               "WebAssembly.Compile is disallowed on the main thread, "
               "if the buffer size is larger than 8MB. Use "
               "WebAssembly.compile, compile on a worker thread, or use the flag "
               "`--enable-features=WebAssemblyUnlimitedSyncCompilation`.");
    return true;
  }
  return false;
}

bool InstanceOverride(const v8::FunctionCallbackInfo<v8::Value>& args) {
  if (args.Length() < 1) {
    return false;
  }
  v8::Local<v8::Value> source = args[0];
  if (!source->IsWasmModuleObject()) {
    return false;
  }
  v8::CompiledWasmModule compiled =
      source.As<v8::WasmModuleObject>()->GetCompiledModule();
  if (compiled.GetWireBytesRef().size() > kWasmWireBytesLimit) {
    ThrowRange(args.GetIsolate(),
               "WebAssembly.Instance is disallowed on the main thread, "
               "if the buffer size is larger than 8MB. Use "
               "WebAssembly.instantiate, or use the flag "
               "`--enable-features=WebAssemblyUnlimitedSyncCompilation`.");
    return true;
  }
  return false;
}

// Поведение V8 по умолчанию (`NoExtension`): поток воркера пределов не имеет.
bool NoOverride(const v8::FunctionCallbackInfo<v8::Value>&) {
  return false;
}

template <class T>
v8::Local<T> ptr_to_local(const T* ptr) {
  static_assert(sizeof(v8::Local<T>) == sizeof(T*), "");
  return *reinterpret_cast<const v8::Local<T>*>(&ptr);
}

template <class T>
const T* local_to_ptr(v8::Local<T> local) {
  return *reinterpret_cast<const T**>(&local);
}

}  // namespace

extern "C" {

// Объект `WebAssembly.CompileError` текущего контекста с сообщением `message`
// (хендл — в текущей области).
const v8::Value* untra_wasm_compile_error(const v8::String* message) {
  return local_to_ptr(v8::Exception::WasmCompileError(ptr_to_local(message)));
}

// Колбэки изолята: `main` — предел главного потока, иначе — без пределов.
void untra_wasm_limits(v8::Isolate* isolate, bool main) {
  isolate->SetWasmModuleCallback(main ? ModuleOverride : NoOverride);
  isolate->SetWasmInstanceCallback(main ? InstanceOverride : NoOverride);
}

}  // extern "C"
