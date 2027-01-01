#!/usr/bin/env bash
# Сборка ANGLE + SwiftShader (Vulkan) ревизии Chrome 157.0.8103.78 для крейта webgl (ADR 071).
# Всё — на томе: depot_tools в $TOOLS/depot_tools, исходники в $TOOLS/angle, кеши в $CACHE.
# Результат: $TOOLS/angle/out/untra/{libEGL,libGLESv2,libvk_swiftshader}.{so|dylib}, libvulkan.{so.1|dylib},
# vk_swiftshader_icd.json — каталог для `Backend::load` (тесты: UNTRA_ANGLE_DIR). Хосты: Linux, macOS.
# Замер на WSL2 (10 потоков): fetch+sync+hooks ~5 мин, 14 ГБ; ninja 13 мин; out — 133 МБ.
set -euo pipefail
TOOLS=${TOOLS:-/Volumes/Untra/tools}
CACHE=${CACHE:-/Volumes/Untra/tmp/webgl/home}
# Ревизия ANGLE из DEPS Chromium 157.0.8103.78; её DEPS приводит SwiftShader 0f87bb2d — ту же, что в Chrome.
ANGLE_REV=c56e2a4a9b8cb0040920c995a268be559ba53f1c
export HOME=$CACHE XDG_CACHE_HOME=$CACHE/.cache VPYTHON_VIRTUALENV_ROOT=$CACHE/.vpython-root \
  CIPD_CACHE_DIR=$CACHE/.cipd-cache DEPOT_TOOLS_UPDATE=0 DEPOT_TOOLS_METRICS=0
export PATH=$TOOLS/depot_tools:$PATH
# depot_tools — тот коммит, которым собиралась ANGLE (без самообновления: DEPOT_TOOLS_UPDATE=0).
DEPOT_TOOLS_REV=2e69d2953ddf4a4c671c701773991ff68475db00
if [ ! -d "$TOOLS/depot_tools/.git" ]; then
  git init -q "$TOOLS/depot_tools"
  git -C "$TOOLS/depot_tools" remote add origin https://chromium.googlesource.com/chromium/tools/depot_tools.git
fi
if [ "$(git -C "$TOOLS/depot_tools" rev-parse -q --verify HEAD || true)" != "$DEPOT_TOOLS_REV" ]; then
  git -C "$TOOLS/depot_tools" fetch -q --depth 1 origin "$DEPOT_TOOLS_REV"
  git -C "$TOOLS/depot_tools" -c advice.detachedHead=false switch -q --detach FETCH_HEAD
fi
mkdir -p "$TOOLS/angle" && cd "$TOOLS/angle"
if [ ! -d .git ]; then
  git init -q && git remote add origin https://chromium.googlesource.com/angle/angle.git
fi
git fetch -q --depth 1 origin "$ANGLE_REV" && git -c advice.detachedHead=false switch -q --detach FETCH_HEAD
cat > .gclient <<'EOF'
solutions = [
  { "name": ".", "url": "https://chromium.googlesource.com/angle/angle.git", "deps_file": "DEPS", "managed": False, "custom_deps": {}, "custom_vars": {} },
]
EOF
gclient sync --no-history --shallow --nohooks
gclient runhooks
case "$(uname -s)" in
  Linux) GN=buildtools/linux64/gn ;;
  # Metal собирается, как в Chrome для macOS (без него libGLESv2 не линкуется: IOSurface/QuartzCore);
  # бэкенд выбирает ffi.rs явно — Vulkan+SwiftShader (ADR 071), как на Linux.
  Darwin) GN=buildtools/mac/gn ;;
  *) echo "build-angle.sh: хост $(uname -s) не поддержан" >&2; exit 1 ;;
esac
mkdir -p out/untra
cat > out/untra/args.gn <<'EOF'
is_debug = false
dcheck_always_on = false
symbol_level = 0
is_component_build = false
angle_build_tests = false
angle_enable_vulkan = true
angle_enable_swiftshader = true
angle_enable_gl = false
angle_enable_null = false
angle_enable_wgpu = false
angle_has_frame_capture = false
angle_has_histograms = false
use_remoteexec = false
use_siso = false
EOF
"$GN" gen out/untra
third_party/ninja/ninja -C out/untra libEGL libGLESv2 \
  third_party/SwiftShader/src/Vulkan:icd_file third_party/SwiftShader/src/Vulkan:swiftshader_libvulkan \
  third_party/vulkan-loader/src:libvulkan
