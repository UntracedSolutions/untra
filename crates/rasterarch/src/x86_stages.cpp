// Растр Skia для NEON с результатами x86 (ADR 145, 147): стадии конвейера (lowp и highp) и наложение
// строк N32. `SkRasterPipeline_opts.h` и `SkBlitRow_opts.h` берутся из OUT_DIR — копии Skia с патчем
// `x86-results.patch` (ветки `SKRP_X86_RESULTS`), операции SSE над float — `x86_math.h`.
// Собирается только для aarch64 (build.rs); отдельное пространство имён — как у SkOpts_*.cpp.

#define SKRP_X86_RESULTS
#define SK_OPTS_NS untra_x86

#include "src/core/SkBlitRow.h"
#include "src/core/SkOpts.h"
#include "src/core/SkOptsTargets.h"

#include "x86_math.h"

#define SK_OPTS_TARGET SK_OPTS_TARGET_DEFAULT
#include "src/opts/SkOpts_SetTarget.h"

#include "src/opts/SkBlitRow_opts.h"         // IWYU pragma: keep
#include "src/opts/SkRasterPipeline_opts.h"  // IWYU pragma: keep

#include "src/opts/SkOpts_RestoreTarget.h"

namespace {
#define M(st) (SkOpts::StageFn)SK_OPTS_NS::st,
const SkOpts::StageFn kX86Highp[] = {SK_RASTER_PIPELINE_OPS_ALL(M)};
#undef M
static_assert(sizeof(kX86Highp) == sizeof(SkOpts::ops_highp), "таблица highp другого размера");

#define M(st) (SkOpts::StageFn)SK_OPTS_NS::lowp::st,
const SkOpts::StageFn kX86Lowp[] = {SK_RASTER_PIPELINE_OPS_LOWP(M)};
#undef M
static_assert(sizeof(kX86Lowp) == sizeof(SkOpts::ops_lowp), "таблица lowp другого размера");
}  // namespace

// Подменяет таблицы стадий и наложение строк (как `SkOpts::Init_*` на x86). Шаг конвейера не
// меняется: оба пространства — NEON, ширина вектора та же.
extern "C" __attribute__((visibility("default"))) void untra_rasterarch_use_x86(void) {
    for (size_t i = 0; i < sizeof(kX86Highp) / sizeof(kX86Highp[0]); i++) {
        SkOpts::ops_highp[i] = kX86Highp[i];
    }
    SkOpts::just_return_highp = (SkOpts::StageFn)SK_OPTS_NS::just_return;
    SkOpts::start_pipeline_highp = SK_OPTS_NS::start_pipeline;
    for (size_t i = 0; i < sizeof(kX86Lowp) / sizeof(kX86Lowp[0]); i++) {
        SkOpts::ops_lowp[i] = kX86Lowp[i];
    }
    SkOpts::just_return_lowp = (SkOpts::StageFn)SK_OPTS_NS::lowp::just_return;
    SkOpts::start_pipeline_lowp = SK_OPTS_NS::lowp::start_pipeline;
    SkOpts::blit_row_s32a_opaque = SK_OPTS_NS::blit_row_s32a_opaque;
}
