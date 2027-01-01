// Платформа V8 процесса: `DefaultPlatform` с настенными часами от Rust
// (`wall_millis` в `untra_platform_new`) и задачами переднего плана в очереди изолята
// (`engine.rs`). Повторяет `CustomPlatform` крейта `v8` 152.2.0
// (`src/binding.cc`), у которой часы не заменяются (ADR 057, раздел «Платформа
// и часы»): в Windows `v8::base::Time::Now()` стоит на грубых
// `GetSystemTimeAsFileTime`, а `base::Time::Now()` Chromium — на точных.
//
// Наследование от `DefaultPlatform`, а не от `v8::Platform`, обязательно:
// `NotifyIsolateShutdown` (зовёт `Drop` изолята крейта `v8`) приводит платформу
// к `DefaultPlatform` и ждёт в ней исполнителя этого изолята.

#include <algorithm>
#include <map>
#include <memory>
#include <mutex>
#include <thread>
#include <utility>

#include "include/v8-platform.h"
#include "src/libplatform/default-platform.h"

extern "C" {
// Мс от эпохи Unix (`engine.rs`). Указателем, а не по имени: функция с
// `no_mangle` попала бы в экспорты `untra.dll`.
using WallMillis = double (*)();

// Экспорты крейта `v8` (`src/platform.rs`): передают задачу во владение
// `PlatformImpl`; `context` — `Box<Box<dyn PlatformImpl>>`.
void v8__Platform__CustomPlatform__BASE__PostTask(void* context, void* isolate,
                                                  void* task);
void v8__Platform__CustomPlatform__BASE__PostNonNestableTask(void* context,
                                                             void* isolate,
                                                             void* task);
void v8__Platform__CustomPlatform__BASE__PostDelayedTask(
    void* context, void* isolate, void* task, double delay_in_seconds);
void v8__Platform__CustomPlatform__BASE__PostNonNestableDelayedTask(
    void* context, void* isolate, void* task, double delay_in_seconds);
void v8__Platform__CustomPlatform__BASE__PostIdleTask(void* context,
                                                      void* isolate,
                                                      void* task);
void v8__Platform__CustomPlatform__BASE__DROP(void* context);
}

namespace {

class TaskRunner final : public v8::TaskRunner {
 public:
  TaskRunner(std::shared_ptr<v8::TaskRunner> wrapped, void* context,
             v8::Isolate* isolate)
      : wrapped_(std::move(wrapped)), context_(context), isolate_(isolate) {}

  bool IdleTasksEnabled() override { return wrapped_->IdleTasksEnabled(); }
  bool NonNestableTasksEnabled() const override {
    return wrapped_->NonNestableTasksEnabled();
  }
  bool NonNestableDelayedTasksEnabled() const override {
    return wrapped_->NonNestableDelayedTasksEnabled();
  }

 protected:
  void PostTaskImpl(std::unique_ptr<v8::Task> task,
                    const v8::SourceLocation&) override {
    v8__Platform__CustomPlatform__BASE__PostTask(context_, isolate_,
                                                 task.release());
  }
  void PostNonNestableTaskImpl(std::unique_ptr<v8::Task> task,
                               const v8::SourceLocation&) override {
    v8__Platform__CustomPlatform__BASE__PostNonNestableTask(context_, isolate_,
                                                            task.release());
  }
  void PostDelayedTaskImpl(std::unique_ptr<v8::Task> task,
                           double delay_in_seconds,
                           const v8::SourceLocation&) override {
    v8__Platform__CustomPlatform__BASE__PostDelayedTask(
        context_, isolate_, task.release(), std::max(delay_in_seconds, 0.0));
  }
  void PostNonNestableDelayedTaskImpl(std::unique_ptr<v8::Task> task,
                                      double delay_in_seconds,
                                      const v8::SourceLocation&) override {
    v8__Platform__CustomPlatform__BASE__PostNonNestableDelayedTask(
        context_, isolate_, task.release(), std::max(delay_in_seconds, 0.0));
  }
  void PostIdleTaskImpl(std::unique_ptr<v8::IdleTask> task,
                        const v8::SourceLocation&) override {
    v8__Platform__CustomPlatform__BASE__PostIdleTask(context_, isolate_,
                                                     task.release());
  }

 private:
  std::shared_ptr<v8::TaskRunner> wrapped_;
  void* context_;
  v8::Isolate* isolate_;
};

class Platform final : public v8::platform::DefaultPlatform {
 public:
  Platform(int threads, void* context, WallMillis wall_millis)
      : DefaultPlatform(threads, v8::platform::IdleTaskSupport::kDisabled),
        context_(context),
        wall_millis_(wall_millis) {}
  ~Platform() override { v8__Platform__CustomPlatform__BASE__DROP(context_); }

  // `CurrentClockTimeMilliseconds` (`Date.now()`) и `…HighResolution` базового
  // класса берут время отсюда же.
  double CurrentClockTimeMillis() override { return wall_millis_(); }

  std::shared_ptr<v8::TaskRunner> GetForegroundTaskRunner(
      v8::Isolate* isolate, v8::TaskPriority priority) override {
    auto original = DefaultPlatform::GetForegroundTaskRunner(isolate, priority);
    std::lock_guard<std::mutex> lock(mutex_);
    auto& slot = runners_[{isolate, priority}];
    if (auto runner = slot.lock()) return runner;
    auto runner =
        std::make_shared<TaskRunner>(std::move(original), context_, isolate);
    slot = runner;
    return runner;
  }

 private:
  void* context_;
  WallMillis wall_millis_;
  std::mutex mutex_;
  // Слабые ссылки: исполнитель живёт, пока его держит V8.
  std::map<std::pair<v8::Isolate*, v8::TaskPriority>, std::weak_ptr<TaskRunner>>
      runners_;
};

}  // namespace

// Новая платформа; `context` переходит к ней, `wall_millis` — её часы. Потоков пула — по числу ядер, не
// больше 16 (как `v8__Platform__NewCustomPlatform` при нуле).
extern "C" v8::Platform* untra_platform_new(void* context,
                                            WallMillis wall_millis) {
  int threads = static_cast<int>(std::thread::hardware_concurrency());
  return new Platform(std::clamp(threads, 1, 16), context, wall_millis);
}
