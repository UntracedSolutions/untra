# V8 со сжатием указателей под Windows x64 — один раз из исходников (ADR 012, 116; release-checklist B6).
# Готового ptrcomp-архива rusty_v8 для x86_64-pc-windows-msvc нет, поэтому V8_FROM_SOURCE=1 по дереву rusty_v8 с подмодулями.
# Результат: <корень>\cache\v8\rusty_v8_ptrcomp_release_<цель>.lib и src_binding_ptrcomp_release_<цель>.rs;
# дальше сборка Untra берёт их через RUSTY_V8_ARCHIVE / RUSTY_V8_SRC_BINDING_PATH (env.ps1).
# Шаги идемпотентны: после обрыва запуск продолжает с места (клон докачивается, gn_out не чистится).
#   -Stage fetch  — только исходники и инструменты сборки (сеть, без компиляции);
#   -Stage build  — компиляция (тяжело: запускать по правилу нагрузки update-69);
#   -Stage all    — оба шага.
param(
    [string]$Root = $env:UNTRA_WIN_ROOT,
    [ValidateSet('fetch', 'build', 'all')] [string]$Stage = 'all',
    [string]$Version,                  # версия крейта v8; по умолчанию — versions.toml [v8] crate
    [string]$Toolchain,                # тулчейн Rust; по умолчанию — rust-toolchain.toml Untra
    [string]$Repo = 'https://github.com/denoland/rusty_v8.git',
    [string]$ToolsWin,                 # каталог с содержимым подмодуля tools/win (без сети); иначе — архив googlesource, как в CI rusty_v8
    [switch]$Force                     # пересобрать при готовом кэше (только при смене версии)
)
. (Join-Path $PSScriptRoot 'env.ps1') -Root $Root

if (-not $Version) { $Version = Get-TomlValue (Join-Path $UntraRepo 'versions.toml') 'v8' 'crate' }
if (-not $Toolchain) { $Toolchain = Get-TomlValue (Join-Path $UntraRepo 'rust-toolchain.toml') 'toolchain' 'channel' }
if (-not $Version -or -not $Toolchain) { throw 'Не заданы -Version/-Toolchain и нет репозитория Untra для их чтения' }

$Src = Join-Path $Root 'v8src'
$TargetDir = Join-Path $Root 'v8-target'
$BuildDir = Join-Path $TargetDir "$Triple\release"     # build_dir() крейта v8: <target>\<цель>\release
$GnOut = Join-Path $BuildDir 'gn_out'
$git = (Get-Command git.exe).Source

if ((Test-Path $V8Lib) -and (Test-Path $V8Binding) -and -not $Force) {
    # Метки кэша (env.ps1 Test-V8Cache): версия крейта v8 и sha256. Для кэша без меток — только если дерево v8src той же версии.
    $vcrate = Join-Path $Src 'Cargo.toml'
    if (-not (Test-Path "$V8Lib.version") -and (Test-Path $vcrate) -and ((Get-TomlValue $vcrate 'package' 'version') -eq $Version)) {
        Set-Content -Path "$V8Lib.version" -Value $Version -Encoding ascii
        if (-not (Test-Path "$V8Lib.sha256")) { Set-Content -Path "$V8Lib.sha256" -Value ('{0}  {1}' -f (Get-Sha256 $V8Lib), (Split-Path -Leaf $V8Lib)) -Encoding ascii }
        Set-Status 'v8' "метка версии $Version записана для готового кэша (дерево v8src той же версии)"
    }
    Set-Status 'v8' "кэш уже есть: $V8Lib — пересборка не нужна"
    return
}

# Для крейта v8 нужны: собственный тулчейн не нужен — тот же, что у Untra (RUSTUP_TOOLCHAIN перекрывает rust-toolchain.toml rusty_v8).
$env:RUSTUP_TOOLCHAIN = $Toolchain
$env:CARGO_TARGET_DIR = $TargetDir
Remove-Item Env:RUSTY_V8_ARCHIVE, Env:RUSTY_V8_SRC_BINDING_PATH -ErrorAction SilentlyContinue
# libclang для bindgen — закреплённый пакет Chromium (build.rs скачивает его при пустом LIBCLANG_PATH), как у готовых сборок.
Remove-Item Env:LIBCLANG_PATH -ErrorAction SilentlyContinue
$env:V8_FROM_SOURCE = '1'
$env:DEPOT_TOOLS_WIN_TOOLCHAIN = '0'   # локальная VS 2022, без упакованного тулчейна Google
$env:PYTHONDONTWRITEBYTECODE = '1'

# Подмодуль tools/win помечен update=none (зеркало отдаёт коммиты раньше объектов), а BUILD.gn abseil
# ссылается на //tools/win/DebugVisualizers. CI rusty_v8 кладёт туда архив закреплённого коммита — делаем так же.
function Install-ToolsWin([bool]$AllowNetwork) {
    $dir = Join-Path $Src 'tools\win'
    if (Test-Path (Join-Path $dir 'DebugVisualizers\BUILD.gn')) { return }
    if ($ToolsWin) {
        if (-not (Test-Path (Join-Path $ToolsWin 'DebugVisualizers\BUILD.gn'))) { throw "В $ToolsWin нет DebugVisualizers\BUILD.gn" }
        Copy-Item (Join-Path $ToolsWin '*') $dir -Recurse -Force
        return
    }
    if (-not $AllowNetwork) { throw "Нет $dir\DebugVisualizers: -Stage fetch или -ToolsWin <каталог>" }
    $line = (& $git -C $Src submodule status tools/win) -replace '^[-+ U]', ''
    $commit = ($line -split ' ')[0]
    if ($commit -notmatch '^[0-9a-f]{40}$') { throw "Не прочитан коммит подмодуля tools/win: '$line'" }
    $tgz = Join-Path $env:TMP "tools-win-$commit.tar.gz"
    Invoke-Logged 'v8-fetch' 'curl.exe' @('-fL', '-o', $tgz, "https://chromium.googlesource.com/chromium/src/tools/win/+archive/$commit.tar.gz")
    New-Item -ItemType Directory -Force $dir | Out-Null
    Invoke-Logged 'v8-fetch' 'tar.exe' @('-xzf', $tgz, '-C', $dir)
    Remove-Item $tgz -Force
}

try {
if ($Stage -in 'fetch', 'all') {
    Set-Status 'v8-fetch' "начало: rusty_v8 v$Version -> $Src"
    Invoke-Logged 'v8-fetch' (Join-Path $rustupBin 'rustup.exe') @('toolchain', 'install', $Toolchain, '--profile', 'minimal', '--no-self-update')
    # Прерванная установка оставляет тулчейн без rust-std, а rustup считает его целым.
    if (-not (Test-Path (Join-Path $env:RUSTUP_HOME "toolchains\$Toolchain-$Triple\lib\rustlib\$Triple\lib"))) {
        throw "Тулчейн $Toolchain без rust-std: rustup toolchain uninstall и повторить"
    }
    if (-not (Test-Path (Join-Path $Src '.git'))) {
        if (Test-Path $Src) { throw "$Src есть, но не git-клон — разобрать вручную" }
        Invoke-Logged 'v8-fetch' $git @('-c', 'core.longpaths=true', 'clone', '--depth', '1', '--branch', "v$Version",
            '--recurse-submodules', '--shallow-submodules', '--jobs', '4', $Repo, $Src)
    }
    Invoke-Logged 'v8-fetch' $git @('-C', $Src, 'config', 'core.longpaths', 'true')
    # Докачка подмодулей после обрыва; уже скачанные не трогаются.
    Invoke-Logged 'v8-fetch' $git @('-C', $Src, 'submodule', 'update', '--init', '--recursive', '--depth', '1', '--jobs', '4')
    $tag = (& $git -C $Src describe --tags --exact-match 2>$null)
    if ($tag -ne "v$Version") { throw "В $Src не тег v$Version (а '$tag')" }
    Install-ToolsWin $true
    # Инструменты, которые build.rs крейта всё равно скачает: заранее, чтобы сборка не зависела от сети.
    Invoke-Logged 'v8-fetch' $env:PYTHON @('./tools/ninja_gn_binaries.py', '--dir', (Join-Path $BuildDir 'ninja_gn_binaries')) $Src
    Invoke-Logged 'v8-fetch' $env:PYTHON @('./tools/rust_toolchain.py') $Src
    Invoke-Logged 'v8-fetch' $env:PYTHON @('./tools/clang/scripts/update.py', '--output-dir', (Join-Path $BuildDir 'clang')) $Src
    Invoke-Logged 'v8-fetch' $env:PYTHON @('./tools/clang/scripts/update.py', '--output-dir', (Join-Path $BuildDir 'clang'), '--package', 'libclang') $Src
    Set-Status 'v8-fetch' 'готово'
}

if ($Stage -in 'build', 'all') {
    if (-not (Test-Path (Join-Path $Src 'v8\include\v8.h'))) { throw "Нет исходников V8 в ${Src}: сначала -Stage fetch" }
    Install-ToolsWin $false
    # Флаги gn — как у готовой ptrcomp-сборки: фича v8_enable_pointer_compression даёт
    # v8_enable_pointer_compression=true и v8_enable_sandbox=false (build.rs), icu_use_data_file=false — из .gn крейта.
    # GN_ARGS не задаём: лишние аргументы разошлись бы с готовыми сборками других ОС.
    Remove-Item Env:GN_ARGS, Env:EXTRA_GN_ARGS -ErrorAction SilentlyContinue
    $env:PRINT_GN_ARGS = '1'
    Set-Status 'v8-build' "начало: cargo build --release -j $Jobs (ninja -j $Jobs), $GnOut"
    # cargo -j задаёт NUM_JOBS, его build.rs передаёт ninja как -j.
    Invoke-Logged 'v8-build' 'cargo' @('build', '--release', '--locked', '-j', "$Jobs", '--target', $Triple,
        '--features', 'v8_enable_pointer_compression') $Src
    $lib = Join-Path $GnOut 'obj\rusty_v8.lib'
    $binding = Join-Path $GnOut 'src_binding.rs'
    foreach ($f in $lib, $binding) { if (-not (Test-Path $f)) { throw "Сборка прошла, но нет $f" } }
    $gn = Join-Path $GnOut 'args.gn'
    Copy-Item $lib "$V8Lib.part" -Force
    Move-Item "$V8Lib.part" $V8Lib -Force
    Copy-Item $binding $V8Binding -Force
    if (Test-Path $gn) { Copy-Item $gn (Join-Path $V8Cache 'args.gn') -Force }
    $sum = (Get-FileHash -Algorithm SHA256 $V8Lib).Hash.ToLower()
    Set-Content -Path "$V8Lib.version" -Value $Version -Encoding ascii
    Set-Content -Path "$V8Lib.sha256" -Value "$sum  $(Split-Path -Leaf $V8Lib)" -Encoding ascii
    Set-Status 'v8-build' ("готово: {0} ({1:N0} Б, sha256 {2})" -f $V8Lib, (Get-Item $V8Lib).Length, $sum)
}
} catch {
    Set-Status "v8-$Stage" ('ошибка: ' + $_.Exception.Message)
    throw
}
