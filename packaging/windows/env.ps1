# Окружение сборки Untra под Windows x64 (ADR 116). Подключается точкой: . .\env.ps1 -Root <корень> [-Repo <дерево>]
# Корень (-Root или $env:UNTRA_WIN_ROOT) — каталог на NTFS; в нём всё: CARGO_HOME, RUSTUP_HOME, target,
# исходники V8 и Skia, кэш нативных частей (cache\), журналы (logs\), STATUS.txt. На диск системы ничего крупного.
# Инструменты не ставит и настройки Windows не меняет: PATH собирается только для этого процесса.
param([string]$Root = $env:UNTRA_WIN_ROOT, [string]$Repo)

$ErrorActionPreference = 'Stop'
if (-not $Root) { throw 'Корень сборки не задан: -Root <каталог> или $env:UNTRA_WIN_ROOT' }
$Root = [IO.Path]::GetFullPath($Root)
$env:UNTRA_WIN_ROOT = $Root
foreach ($d in 'cargo', 'rustup', 'target', 'cache', 'cache\v8', 'cache\skia', 'logs', 'tmp', 'bin', 'out') {
    New-Item -ItemType Directory -Force -Path (Join-Path $Root $d) | Out-Null
}

# Собираемое дерево Untra: -Repo (его задаёт build.ps1), иначе репозиторий скрипта, иначе клон <корень>\src.
$UntraRepo = if ($Repo) { $Repo } else { [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..')) }
if (-not $Repo -and -not (Test-Path (Join-Path $UntraRepo 'Cargo.toml'))) { $UntraRepo = Join-Path $Root 'src' }

$Triple = 'x86_64-pc-windows-msvc'
$Jobs = 8   # предел для cargo и ninja (V8, Skia)

function Set-Status([string]$Step, [string]$State) {
    $line = '{0} {1} {2}' -f (Get-Date -Format 'yyyy-MM-ddTHH:mm:sszzz'), $Step, $State
    Add-Content -Path (Join-Path $Root 'STATUS.txt') -Value $line -Encoding utf8
    Write-Host $line
}

# Внешняя команда с журналом в logs\<имя>.log; ненулевой код — исключение.
function Invoke-Logged([string]$Log, [string]$Exe, [string[]]$ArgList, [string]$Dir = $null) {
    $logPath = Join-Path $Root "logs\$Log.log"
    Add-Content -Path $logPath -Value ('>>> {0} {1} {2}' -f (Get-Date -Format o), $Exe, ($ArgList -join ' ')) -Encoding utf8
    $old = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    if ($Dir) { Push-Location $Dir }
    try {
        & $Exe @ArgList 2>&1 | ForEach-Object { "$_" } | Out-File -FilePath $logPath -Append -Encoding utf8
        $code = $LASTEXITCODE
    } finally {
        if ($Dir) { Pop-Location }
        $ErrorActionPreference = $old
    }
    if ($code -ne 0) { throw "$Exe завершился с кодом $code (журнал: $logPath)" }
}

# Значение key = "..." из простого TOML (первое вхождение после [section]).
function Get-TomlValue([string]$Path, [string]$Section, [string]$Key) {
    $in = ($Section -eq '')
    foreach ($l in Get-Content $Path) {
        if ($l -match '^\s*\[(.+)\]\s*$') { $in = ($Matches[1] -eq $Section); continue }
        if ($in -and $l -match ('^\s*' + [regex]::Escape($Key) + '\s*=\s*"([^"]*)"')) { return $Matches[1] }
    }
    return $null
}

# PATH: системный и пользовательский из реестра (процесс из WSL мог унаследовать старый), без depot_tools —
# его python3.bat/ninja.bat/gn.bat подменяют инструменты, а сборка V8 идёт без gclient.
$parts = @()
foreach ($scope in 'Machine', 'User') {
    $v = [Environment]::GetEnvironmentVariable('Path', $scope)
    if ($v) { $parts += $v.Split(';') }
}
$parts = $parts | Where-Object { $_ -and -not (Test-Path (Join-Path $_ 'gclient.py')) } | Select-Object -Unique

if (-not $env:LLVM_HOME) { $env:LLVM_HOME = Join-Path $env:ProgramFiles 'LLVM' }
$nasmDir = Join-Path $env:ProgramFiles 'NASM'
$cmakeDir = Join-Path $env:ProgramFiles 'CMake\bin'
$rustupBin = Join-Path $env:USERPROFILE '.cargo\bin'   # прокси rustup/cargo; тулчейны — в <корень>\rustup
$env:Path = (@((Join-Path $Root 'bin'), $rustupBin, $nasmDir, $cmakeDir, (Join-Path $env:LLVM_HOME 'bin')) + $parts) -join ';'

foreach ($t in @((Join-Path $env:LLVM_HOME 'bin\clang-cl.exe'), (Join-Path $env:LLVM_HOME 'bin\libclang.dll'),
                 (Join-Path $nasmDir 'nasm.exe'), (Join-Path $cmakeDir 'cmake.exe'), (Join-Path $rustupBin 'rustup.exe'))) {
    if (-not (Test-Path $t)) { throw "Нет инструмента: $t (скрипт ничего не ставит; список — docs/usage.md, «Windows»)" }
}
if (-not $env:PYTHON) {
    $py = Get-Command python.exe -All -ErrorAction SilentlyContinue |
        Where-Object { $_.Source -notmatch 'WindowsApps' } | Select-Object -First 1
    if (-not $py) { throw 'Нет python.exe (Python 3) в PATH' }
    $env:PYTHON = $py.Source
}
$ninja = Get-Command ninja.exe -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $ninja) { throw 'Нет ninja.exe в PATH' }
# Skia зовёт ninja без -j: обёртка с тем же пределом, что у V8.
$ninjaJ = Join-Path $Root 'bin\ninja-j.cmd'
Set-Content -Path $ninjaJ -Value ('@"{0}" -j {1} %*' -f $ninja.Source, $Jobs) -Encoding ascii
$env:SKIA_NINJA_COMMAND = $ninjaJ

$env:CARGO_HOME = Join-Path $Root 'cargo'
$env:RUSTUP_HOME = Join-Path $Root 'rustup'
$env:CARGO_TARGET_DIR = Join-Path $Root 'target'
$env:TMP = Join-Path $Root 'tmp'
$env:TEMP = $env:TMP
$env:CARGO_INCREMENTAL = '0'
$env:LIBCLANG_PATH = Join-Path $env:LLVM_HOME 'bin'
# cc-rs (build.rs untra-js-core, ADR 057: шим ради ABI V8) — тот же clang-cl, что собирал V8 и Skia.
$env:CC_x86_64_pc_windows_msvc = Join-Path $env:LLVM_HOME 'bin\clang-cl.exe'
$env:CXX_x86_64_pc_windows_msvc = $env:CC_x86_64_pc_windows_msvc
# Статическая CRT (без VC++ redist): V8 (/MT, libcpmt), Skia (/MT), BoringSSL (MultiThreaded), cc — по crt-static.
$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = '-C target-feature=+crt-static'
Remove-Item Env:UNTRA_GATE_PLATFORM -ErrorAction SilentlyContinue   # ADR 044: только для ворот

# Skia с макросами Chrome 157 (ADR 105): тот же файл, что читает env.sh.
$skiaArgsFile = Join-Path $UntraRepo 'packaging\skia-gn-args.txt'
if (Test-Path $skiaArgsFile) {
    $env:SKIA_GN_ARGS = (Get-Content -Raw $skiaArgsFile).Trim()
    # skia-bindings под Windows выключает FreeType (uses_freetype() = false); шрифты у нас через FreeType (ADR 013),
    # без него нет FontMgr::custom_empty и каталог шрифтов не читается. Свой FreeType из third_party/externals.
    $env:SKIA_GN_ARGS += ' skia_use_freetype=true skia_use_system_freetype2=false'
}

# Длинные пути (MAX_PATH 260 у clang-cl/ninja, «Filename too long» у git): исходники Skia — в коротком <корень>\sk
# (копия skia из крейта + git-sync-deps, см. Step-SkiaSource в build.ps1). Офлайн-режим skia-bindings (SKIA_SOURCE_DIR)
# всегда собирает из исходников, поэтому включается, только пока в кэше нет архива двоичных.
$SkiaSrc = Join-Path $Root 'sk'
$env:SKIA_SOURCE_DIR = $null
Remove-Item Env:SKIA_SOURCE_DIR -ErrorAction SilentlyContinue
# Версия крейта из Cargo.lock репозитория сборки (метки кэшей привязаны к ней).
function Get-LockVersion([string]$Name) {
    $lock = Join-Path $UntraRepo 'Cargo.lock'
    if (-not (Test-Path $lock)) { return $null }
    if ((Get-Content -Raw $lock) -match ('name = "' + [regex]::Escape($Name) + '"\r?\nversion = "([^"]+)"')) { return $Matches[1] }
    return $null
}
function Get-Sha256([string]$Path) { (Get-FileHash -Algorithm SHA256 $Path).Hash.ToLower() }
# Каталог крейта версии из Cargo.lock в реестре cargo; $null — не выкачан.
function Get-CrateDir([string]$Name) {
    $v = Get-LockVersion $Name
    if (-not $v) { return $null }
    $dir = Get-ChildItem (Join-Path $env:CARGO_HOME "registry\src\*\$Name-$v") -Directory -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($dir) { return $dir.FullName }
    return $null
}
# Крейт skia-bindings из реестра cargo: каталог, версия, префикс ключа двоичных (первые 20 знаков sha1 из .cargo_vcs_info.json).
function Get-SkiaCrate {
    $dir = Get-CrateDir 'skia-bindings'
    if (-not $dir) { return $null }
    $vcs = Join-Path $dir '.cargo_vcs_info.json'
    if (-not (Test-Path $vcs)) { return $null }
    $v = Get-LockVersion 'skia-bindings'
    $sha = ((Get-Content -Raw $vcs) | ConvertFrom-Json).git.sha1
    [pscustomobject]@{ Dir = $dir; Version = $v; Prefix = $sha.Substring(0, 20); Stamp = "$v $sha" }
}
# Признаки крейта ($Dir\Cargo.toml, [features]) вместе с включаемыми ими; «крейт/признак» — как записано, «dep:» пропущены.
function Expand-CargoFeatures([string]$Dir, [string[]]$Names) {
    $toml = Join-Path $Dir 'Cargo.toml'
    $section = [regex]::Match((Get-Content -Raw $toml), '(?ms)^\[features\]\r?\n(.*?)(?=^\[|\z)')
    if (-not $section.Success) { throw "Нет [features] в $toml" }
    $table = @{}
    foreach ($m in [regex]::Matches($section.Groups[1].Value, '(?ms)^([\w-]+) = \[(.*?)\]')) {
        $table[$m.Groups[1].Value] = @([regex]::Matches($m.Groups[2].Value, '"([^"]+)"') | ForEach-Object { $_.Groups[1].Value })
    }
    $seen = @{}
    $todo = New-Object System.Collections.Queue
    foreach ($n in $Names) { $todo.Enqueue($n) }
    while ($todo.Count) {
        $n = $todo.Dequeue()
        if ($seen.ContainsKey($n) -or $n.StartsWith('dep:')) { continue }
        $seen[$n] = $true
        if ($n.Contains('/')) { continue }
        # Необязательная зависимость — тоже признак, в [features] её нет: на ключ Skia она не влияет.
        if ($table.ContainsKey($n)) { foreach ($x in $table[$n]) { $todo.Enqueue($x) } }
    }
    return @($seen.Keys)
}
# Ключ двоичных Skia по полному набору признаков skia-bindings (его build.rs: binaries::key, Features::to_key).
function Get-SkiaKey([string[]]$Features) {
    # Признаки крейта, которых нет в ключе: features::Features::from_cargo_env их не читает, а embed-freetype и
    # freetype-woff2 под Windows снимаются как лишние (platform::redundant_features).
    $skip = 'default', 'binary-cache', 'embed-icudtl', 'no-compile', 'gpu', 'jpeg', 'webp', 'use-system-jpeg-turbo', 'embed-freetype', 'freetype-woff2'
    $short = @{ 'jpeg-encode' = 'jpege'; 'jpeg-decode' = 'jpegd'; 'webp-encode' = 'webpe'; 'webp-decode' = 'webpd' }
    [string[]]$ids = @($Features | Where-Object { $skip -notcontains $_ } | ForEach-Object { if ($short.ContainsKey($_)) { $short[$_] } else { $_ } } | Select-Object -Unique)
    [Array]::Sort($ids, [StringComparer]::Ordinal)
    $parts = @($SkiaCrate.Prefix, $Triple) + $ids
    if ($env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS -match '\+crt-static') { $parts += 'static' }
    return $parts -join '-'
}
# Признаки skia-bindings, которые даст сборка: skia-safe в crates\gfx\Cargo.toml — общая секция и cfg(windows).
function Get-SkiaFeatures {
    $safeDir = Get-CrateDir 'skia-safe'
    if (-not $safeDir) { return $null }
    $toml = Join-Path $UntraRepo 'crates\gfx\Cargo.toml'
    $names = @()
    $found = $false
    $section = ''
    foreach ($l in Get-Content $toml) {
        if ($l -match '^\s*\[(.+)\]\s*$') {
            $section = $Matches[1]
            if ($section -match 'dependencies\.skia-safe$') { throw "${toml}: skia-safe отдельной секцией [$section] — разбор признаков её не знает" }
            continue
        }
        if ($section -ne 'dependencies' -and $section -ne "target.'cfg(windows)'.dependencies") { continue }
        if ($l -notmatch '^\s*skia-safe\s*=') { continue }
        $found = $true
        if ($l -notmatch 'default-features\s*=\s*false') { $names += 'default' }
        if ($l -match '[\s,{]features\s*=\s*\[([^\]]*)\]') {
            $names += @([regex]::Matches($Matches[1], '"([^"]+)"') | ForEach-Object { $_.Groups[1].Value })
        }
    }
    if (-not $found) { throw "Нет skia-safe в зависимостях $toml" }
    $own = @(Expand-CargoFeatures $safeDir $names | Where-Object { $_.StartsWith('skia-bindings/') } | ForEach-Object { $_.Substring('skia-bindings/'.Length) })
    return @(Expand-CargoFeatures $SkiaCrate.Dir $own)
}
$SkiaCrate = Get-SkiaCrate
# Архив двоичных Skia годится, только если его ключ тот же, что у этой сборки (версия skia-bindings, цель, признаки,
# CRT), и он совпадает с записанным sha256. Ключ не учитывает SKIA_GN_ARGS, поэтому каталог кэша — хеш аргументов и
# признаков. Архивы, уложенные до этого правила, лежат в каталоге по хешу одних аргументов: он только читается.
# Адрес по умолчанию (GitHub, без макросов) не используется никогда.
$skiaCached = $false
$SkiaKey = $null
$SkiaCacheDir = $null
if ($env:SKIA_GN_ARGS) {
    $skiaFeatures = if ($SkiaCrate) { Get-SkiaFeatures } else { $null }
    if ($skiaFeatures) { $SkiaKey = Get-SkiaKey $skiaFeatures }
    $dirOf = {
        param([string]$Text)
        $sha = [Security.Cryptography.SHA256]::Create()
        $h = -join ($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($Text)) | ForEach-Object { $_.ToString('x2') })
        Join-Path $Root ('cache\skia\' + $h.Substring(0, 16))
    }
    $argsDir = & $dirOf $env:SKIA_GN_ARGS
    $SkiaCacheDir = if ($SkiaKey) { & $dirOf ($env:SKIA_GN_ARGS + "`n" + $SkiaKey) } else { $argsDir }
    if ($SkiaKey) {
        $want = "skia-binaries-$SkiaKey.tar.gz"
        foreach ($dir in $SkiaCacheDir, $argsDir) {
            foreach ($a in Get-ChildItem -Path $dir -Filter 'skia-binaries-*.tar.gz' -ErrorAction SilentlyContinue) {
                if ($a.Name -ne $want) { Write-Host "Skia: архив $($a.FullName) с другим ключом, нужен $SkiaKey — не используется"; continue }
                $sum = "$($a.FullName).sha256"
                if ((Test-Path $sum) -and ((Get-Content -Raw $sum).Trim().Split(' ')[0] -eq (Get-Sha256 $a.FullName))) { $skiaCached = $true }
                else { Write-Host "Skia: архив $($a.FullName) без .sha256 или с другой суммой — не используется" }
            }
            if ($skiaCached) { $SkiaCacheDir = $dir; break }
        }
    }
    New-Item -ItemType Directory -Force -Path $SkiaCacheDir | Out-Null
    $env:SKIA_BINARIES_URL = 'file://' + ($SkiaCacheDir -replace '\\', '/') + '/skia-binaries-{key}.tar.gz'
}
# Без архива и без исходников build.rs skia-bindings пошёл бы за ними в сеть: вместо этого — остановка с причиной.
function Assert-SkiaLocal {
    if (-not $SkiaKey) { throw 'Признаки Skia не определены: в реестре cargo нет skia-safe или skia-bindings версии из Cargo.lock (cargo fetch)' }
    if (-not $skiaCached -and -not $env:SKIA_SOURCE_DIR) { throw "Нет ни архива Skia с ключом $SkiaKey в $SkiaCacheDir, ни исходников в ${SkiaSrc}: сначала -Stage natives" }
}
$stampFile = Join-Path $SkiaSrc '.untra-synced'
$skiaSrcOk = $SkiaCrate -and (Test-Path $stampFile) -and ((Get-Content -Raw $stampFile).Trim() -eq $SkiaCrate.Stamp)
if (-not $skiaCached -and $skiaSrcOk) { $env:SKIA_SOURCE_DIR = $SkiaSrc }
# Данные ICU для untra.dll — из тех же исходников Skia (ADR 116, «Данные ICU»): в них tzdata Chrome 157, в V8 — старее.
Remove-Item Env:UNTRA_ICU_DATA -ErrorAction SilentlyContinue
if ($skiaSrcOk) { $env:UNTRA_ICU_DATA = ($SkiaSrc -replace '\\', '/') + '/third_party/externals/icu/common/icudtl.dat' }   # через «/»: путь идёт в строку .incbin
# git (git-sync-deps, подмодули) в этом процессе и потомках: длинные имена файлов во внешних репозиториях Skia.
$env:GIT_CONFIG_COUNT = '1'
$env:GIT_CONFIG_KEY_0 = 'core.longpaths'
$env:GIT_CONFIG_VALUE_0 = 'true'

# BoringSSL ревизии Chrome 157 (ADR 017): собранный кэш, иначе исходники из репозитория.
$BoringSrc = Join-Path $UntraRepo 'third_party\boringssl'
$BoringCache = Join-Path $Root 'cache\boringssl'
$env:BORING_BSSL_SOURCE_PATH = $BoringSrc
$env:BORING_BSSL_ASSUME_PATCHED = '1'
$versionsToml = Join-Path $UntraRepo 'versions.toml'   # до первого клона его нет
$boringRev = if (Test-Path $versionsToml) { Get-TomlValue $versionsToml 'boringssl' 'revision' } else { $null }
$boringCacheRev = if (Test-Path (Join-Path $BoringCache 'REVISION')) { (Get-Content -Raw (Join-Path $BoringCache 'REVISION')).Trim() } else { $null }
if ($boringRev -and $boringCacheRev -and $boringCacheRev -ne $boringRev) {
    Write-Host "BoringSSL: в кэше $boringCacheRev, нужна $boringRev — кэш не используется, будет пересборка"
}
if ((Test-Path (Join-Path $BoringCache 'lib\crypto.lib')) -and (Test-Path (Join-Path $BoringCache 'lib\ssl.lib')) -and
    $boringRev -and $boringCacheRev -eq $boringRev) {
    $env:BORING_BSSL_PATH = $BoringCache
} else {
    Remove-Item Env:BORING_BSSL_PATH -ErrorAction SilentlyContinue
}

# V8 со сжатием указателей — только из кэша (v8.ps1), пересборка лишь при смене версии крейта.
$V8Cache = Join-Path $Root 'cache\v8'
$V8Lib = Join-Path $V8Cache "rusty_v8_ptrcomp_release_$Triple.lib"
$V8Binding = Join-Path $V8Cache "src_binding_ptrcomp_release_$Triple.rs"
# Кэш годится, только если метка версии крейта v8 (.version) равна Cargo.lock, а sha256 архива — записанному v8.ps1.
function Test-V8Cache {
    if (-not ((Test-Path $V8Lib) -and (Test-Path $V8Binding))) { return $false }
    $want = Get-LockVersion 'v8'
    $have = if (Test-Path "$V8Lib.version") { (Get-Content -Raw "$V8Lib.version").Trim() } else { $null }
    if (-not $want -or $have -ne $want) { Write-Host "V8: в кэше крейт '$have', в Cargo.lock '$want' — кэш не используется"; return $false }
    if (-not (Test-Path "$V8Lib.sha256")) { Write-Host 'V8: нет .sha256 — кэш не используется'; return $false }
    if ((Get-Content -Raw "$V8Lib.sha256").Trim().Split(' ')[0] -ne (Get-Sha256 $V8Lib)) { Write-Host 'V8: sha256 архива не совпадает с записанным — кэш не используется'; return $false }
    return $true
}
if (Test-V8Cache) {
    $env:RUSTY_V8_ARCHIVE = $V8Lib
    $env:RUSTY_V8_SRC_BINDING_PATH = $V8Binding
} else {
    Remove-Item Env:RUSTY_V8_ARCHIVE, Env:RUSTY_V8_SRC_BINDING_PATH -ErrorAction SilentlyContinue
}
