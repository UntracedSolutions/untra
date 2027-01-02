// Часовой пояс ICU по потоку изолята. Умолчание ICU одно на процесс, а страницы —
// потоки одного процесса. `TimeZone::createDefault()` отдаёт `DEFAULT_ZONE->clone()`
// (`third_party/icu/source/i18n/timezone.cpp:572-578`), `clone()` виртуальный:
// умолчанием ставится `ThreadZone`, чей `clone()` — клон пояса текущего потока, а без
// него — общего. Сам `ThreadZone` ICU наружу не отдаёт. V8 берёт пояс `Date`, `Intl` и
// `Temporal` только через `createDefault()` и приводит его к `BasicTimeZone`
// (`v8/src/objects/intl-objects.cc:2797`), поэтому клон — всегда от `createTimeZone`.
//
// `clone()` исполняется под замком умолчания ICU: он читает только свой поток и общий
// пояс, который не меняется (новый общий — новый `ThreadZone`), и замков не берёт.

#include <memory>
#include <utility>

#include "unicode/timezone.h"
#include "unicode/ucal.h"
#include "unicode/unistr.h"

namespace {

// Пояс потока; владеет им `untra_time_zone_set_thread`.
thread_local icu::TimeZone* t_zone = nullptr;

class ThreadZone final : public icu::TimeZone {
 public:
  explicit ThreadZone(std::unique_ptr<icu::TimeZone> shared)
      : shared_(std::move(shared)) {}

  icu::TimeZone* clone() const override { return zone().clone(); }

  // Без RTTI у этого класса сравнение базы (`typeid(*this)`) недопустимо.
  bool operator==(const icu::TimeZone& that) const override {
    return this == &that;
  }

  int32_t getOffset(uint8_t era, int32_t year, int32_t month, int32_t day,
                    uint8_t day_of_week, int32_t millis,
                    UErrorCode& status) const override {
    return zone().getOffset(era, year, month, day, day_of_week, millis, status);
  }
  int32_t getOffset(uint8_t era, int32_t year, int32_t month, int32_t day,
                    uint8_t day_of_week, int32_t millis, int32_t month_length,
                    UErrorCode& status) const override {
    return zone().getOffset(era, year, month, day, day_of_week, millis,
                            month_length, status);
  }
  void getOffset(UDate date, UBool local, int32_t& raw_offset,
                 int32_t& dst_offset, UErrorCode& status) const override {
    zone().getOffset(date, local, raw_offset, dst_offset, status);
  }
  // Общий пояс неизменяем.
  void setRawOffset(int32_t) override {}
  int32_t getRawOffset() const override { return zone().getRawOffset(); }
  UBool useDaylightTime() const override { return zone().useDaylightTime(); }
  UBool inDaylightTime(UDate date, UErrorCode& status) const override {
    return zone().inDaylightTime(date, status);
  }
  UClassID getDynamicClassID() const override {
    static char class_id = 0;
    return &class_id;
  }

 private:
  const icu::TimeZone& zone() const { return t_zone ? *t_zone : *shared_; }

  const std::unique_ptr<icu::TimeZone> shared_;
};

// Пояс по ID; пусто — ICU его не знает (`createTimeZone` отдаёт `Etc/Unknown`).
std::unique_ptr<icu::TimeZone> create(const char* id) {
  std::unique_ptr<icu::TimeZone> zone(
      icu::TimeZone::createTimeZone(icu::UnicodeString::fromUTF8(id)));
  icu::UnicodeString actual;
  if (!zone || zone->getID(actual) ==
                   icu::UnicodeString(UCAL_UNKNOWN_ZONE_ID, -1, US_INV)) {
    return nullptr;
  }
  return zone;
}

void adopt(std::unique_ptr<icu::TimeZone> shared) {
  icu::TimeZone::adoptDefault(new ThreadZone(std::move(shared)));
}

}  // namespace

extern "C" {

// Общим поясом процесса становится `id`, а `nullptr` — нынешнее умолчание ICU (звать до
// первого `ThreadZone`). `false` — ICU пояса не знает, прежний остаётся.
bool untra_time_zone_set_shared(const char* id) {
  std::unique_ptr<icu::TimeZone> zone =
      id ? create(id)
         : std::unique_ptr<icu::TimeZone>(icu::TimeZone::createDefault());
  if (!zone) {
    return false;
  }
  adopt(std::move(zone));
  return true;
}

bool untra_time_zone_known(const char* id) { return create(id) != nullptr; }

// Один ли это пояс по каноническому ID (Blink `CanonicalEquals`,
// `core/timezone/timezone_controller.cc`); `b` = `nullptr` — общий пояс процесса.
bool untra_time_zone_same(const char* a, const char* b) {
  icu::UnicodeString id_b;
  if (b) {
    id_b = icu::UnicodeString::fromUTF8(b);
  } else {
    icu::TimeZone* own = std::exchange(t_zone, nullptr);
    std::unique_ptr<icu::TimeZone> shared(icu::TimeZone::createDefault());
    t_zone = own;
    if (!shared) {
      return false;
    }
    shared->getID(id_b);
  }
  icu::UnicodeString id_a = icu::UnicodeString::fromUTF8(a);
  if (id_a == id_b) {
    return true;
  }
  UErrorCode status = U_ZERO_ERROR;
  icu::UnicodeString canonical_a, canonical_b;
  icu::TimeZone::getCanonicalID(id_a, canonical_a, status);
  icu::TimeZone::getCanonicalID(id_b, canonical_b, status);
  return U_SUCCESS(status) && canonical_a == canonical_b;
}

// Пояс текущего потока; `nullptr` — общий. `false` — ICU пояса не знает, прежний остаётся.
bool untra_time_zone_set_thread(const char* id) {
  std::unique_ptr<icu::TimeZone> zone;
  if (id) {
    zone = create(id);
    if (!zone) {
      return false;
    }
  }
  delete std::exchange(t_zone, zone.release());
  return true;
}

}  // extern "C"
