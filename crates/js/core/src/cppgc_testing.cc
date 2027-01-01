// `cppgc::testing::OverrideEmbedderStackStateScope` (`include/cppgc/testing.h`,
// открытый API V8 для тестов встраивающего) для `testing.rs`: крейт `v8` его не
// связывает. Объект `CPPGC_STACK_ALLOCATED` живёт на стеке этой функции, пока
// исполняется `f(data)`; имя и ABI конструктора и деструктора — от компилятора
// (ADR 057, «Экспорты V8 без искажённых имён»). Отдельный объект: в сборку без
// `testing` не попадает.

#include "include/cppgc/testing.h"
#include "include/v8-cppgc.h"

extern "C" {

// `f` не раскручивает стек через эту функцию (Rust ловит панику сам).
void untra_without_embedder_stack(v8::CppHeap* heap, void (*f)(void*),
                                  void* data) {
  cppgc::testing::OverrideEmbedderStackStateScope scope(
      heap->GetHeapHandle(), cppgc::EmbedderStackState::kNoHeapPointers);
  f(data);
}

}  // extern "C"
