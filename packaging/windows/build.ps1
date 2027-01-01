# Сборка untra.exe и untra.dll под Windows x64 (ADR 116, ADR 130).
# Исходники: без -Bundle — репозиторий, в котором лежит скрипт, на месте; с -Bundle — клон <корень>\src. Скрипт из самого
# <корень>\src или вне репозитория без -Bundle обновляет этот клон из его origin.
#   -Stage fetch    — клон или его обновление (кроме сборки на месте), тулчейн Rust, крейты из Cargo.lock;
#   -Stage v8       — библиотека V8 (см. Resolve-V8): RUSTY_V8_ARCHIVE, иначе V8_FROM_SOURCE=1 — сборка v8.ps1, иначе кэш,
#                     иначе архив из релиза Untra; cli делает то же, если этот шаг пропущен;
#   -Stage natives  — Skia и BoringSSL один раз (cargo build -p untra-gfx -p untra-net) и укладка в кэш;
#   -Stage cli      — cargo build --profile dist -p untra-launcher -p untra-engine -> <корень>\out\untra.exe (загрузчик) и
#                     <корень>\out\untra.dll (движок); нет любого из двух — ошибка, не пропуск;
#   -Stage check    — проверка поставки для обоих файлов: размер загрузчика, стек, экспорты, зависимости, --version, profile new/check, fetch и run на example.com, числа;
#   -Stage all      — всё по порядку. natives и cli тяжёлые.
# Каталоги сборки не чистятся: после обрыва cargo/ninja продолжают с места.
param(
    [string]$Root = $env:UNTRA_WIN_ROOT,
    [ValidateSet('fetch', 'v8', 'natives', 'cli', 'check', 'all')] [string]$Stage = 'all',
    [string]$Bundle = $env:UNTRA_BUNDLE,         # git bundle с исходниками Untra; не задан — см. выше
    [string]$Branch = 'main',
    [string]$CheckUrl = 'https://example.com/',
    [string]$V8ReleaseUrl = $env:UNTRA_V8_RELEASE_URL   # каталог с файлами релиза V8 (зеркало); суммы при скачивании и в кэше — по versions.toml
)
$ScriptRepo = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..'))
$CloneDir = if ($Root) { [IO.Path]::GetFullPath((Join-Path $Root 'src')) } else { $null }   # пустой корень отвергнет env.ps1
$InPlace = -not $Bundle -and $ScriptRepo -ne $CloneDir -and (Test-Path (Join-Path $ScriptRepo 'Cargo.toml'))
$SrcDir = if ($InPlace) { $ScriptRepo } else { $CloneDir }

# Окружение перечитывается на уровне скрипта (не в функции — иначе переменные останутся в её области):
# после клона src появляется skia-gn-args.txt, после natives — кэш BoringSSL.
$EnvPs1 = Join-Path $PSScriptRoot 'env.ps1'
. $EnvPs1 -Root $Root -Repo $SrcDir
$git = (Get-Command git.exe).Source

function Get-ToolchainVersion {
    $t = Get-TomlValue (Join-Path $SrcDir 'rust-toolchain.toml') 'toolchain' 'channel'
    if (-not $t) { throw "Нет $SrcDir\rust-toolchain.toml" }
    return $t
}

function Get-CargoArgs([string[]]$CargoArgs) {
    $env:RUSTUP_TOOLCHAIN = Get-ToolchainVersion
    return @('build', '--profile', 'dist', '-j', "$Jobs", '--target', $Triple) + $CargoArgs
}

function Invoke-Cargo([string]$Log, [string[]]$CargoArgs) { Invoke-Logged $Log 'cargo' (Get-CargoArgs $CargoArgs) $SrcDir }

# BoringSSL собираемого дерева: ревизия исходников записана в third_party\README.md и должна быть той же, что в versions.toml.
function Assert-BoringSource {
    $dir = Join-Path $SrcDir 'third_party\boringssl'
    if (-not (Test-Path (Join-Path $dir 'CMakeLists.txt'))) { throw "Нет исходников BoringSSL: $dir" }
    $want = Get-TomlValue (Join-Path $SrcDir 'versions.toml') 'boringssl' 'revision'
    $row = Select-String -Path (Join-Path $SrcDir 'third_party\README.md') -Pattern '^\| `boringssl/` .*revision `([0-9a-f]{40})`' | Select-Object -First 1
    $have = if ($row) { $row.Matches[0].Groups[1].Value } else { $null }
    if (-not $want -or $have -ne $want) { throw "BoringSSL: в $dir ревизия '$have' (third_party\README.md), в versions.toml '$want'" }
}

function Step-Fetch {
    if ($InPlace) { Set-Status 'src' "исходники на месте: $SrcDir" }
    else { Set-Status 'src' "начало: $Bundle ($Branch) -> $SrcDir" }
    if ($InPlace) {
        # Чужой рабочий каталог: ни fetch, ни checkout.
    } elseif (-not (Test-Path (Join-Path $SrcDir '.git'))) {
        if (-not $Bundle -or -not (Test-Path $Bundle)) { throw "Нет bundle: -Bundle <файл> или `$env:UNTRA_BUNDLE" }
        if (Test-Path $SrcDir) { throw "$SrcDir есть, но не git-клон — разобрать вручную" }
        Invoke-Logged 'src' $git @('-c', 'core.longpaths=true', 'clone', '--branch', $Branch, $Bundle, $SrcDir)
        Invoke-Logged 'src' $git @('-C', $SrcDir, 'config', 'core.longpaths', 'true')
    } else {
        # Локальных правок в клоне сборки быть не должно.
        # Без -Bundle берётся origin клона (bundle, из которого он сделан; передача перезаписывает файл на месте).
        $from = if ($Bundle -and (Test-Path $Bundle)) { $Bundle } else { 'origin' }
        Invoke-Logged 'src' $git @('-C', $SrcDir, 'fetch', $from, $Branch)
        # Клон сборки одноразовый: ветка ставится ровно на выкачанную (прежняя могла разойтись с bundle, ff невозможен).
        $dirty = @(& $git -C $SrcDir status --porcelain).Count
        $ahead = [int](& $git -C $SrcDir rev-list --count 'FETCH_HEAD..HEAD')
        $was = (& $git -C $SrcDir rev-parse --short=12 HEAD)
        if ($dirty -or $ahead) {
            Set-Status 'src' "ВНИМАНИЕ: checkout --force сотрёт локальное в клоне: файлов с правками $dirty, коммитов вне выкачанной ревизии $ahead (HEAD $was)"
        }
        Invoke-Logged 'src' $git @('-C', $SrcDir, 'checkout', '--force', '-B', $Branch, 'FETCH_HEAD')
    }
    Set-Status 'src' ('готово: ' + (& $git -C $SrcDir log -1 --format='%h %s'))

    $toolchain = Get-ToolchainVersion
    Invoke-Logged 'src' (Join-Path $rustupBin 'rustup.exe') @('toolchain', 'install', $toolchain, '--profile', 'minimal', '--no-self-update')
    # Прерванная установка оставляет тулчейн без rust-std, а rustup считает его целым.
    if (-not (Test-Path (Join-Path $env:RUSTUP_HOME "toolchains\$toolchain-$Triple\lib\rustlib\$Triple\lib"))) {
        throw "Тулчейн $toolchain без rust-std: rustup toolchain uninstall и повторить"
    }

    Assert-BoringSource
    # Крейты заранее: признаки и исходники Skia читаются из реестра cargo ещё до первой сборки (env.ps1, Step-SkiaSource).
    $env:RUSTUP_TOOLCHAIN = $toolchain
    Invoke-Logged 'src' 'cargo' @('fetch', '--locked', '--target', $Triple) $SrcDir
    Set-Status 'src' 'крейты выкачаны'
}

# skia-bindings этой сборки по сообщениям самого cargo (повтор готовой сборки): признаки, OUT_DIR и вывод build.rs.
# В target лежат каталоги и от других наборов признаков, по времени их не различить.
function Get-SkiaBuild([string[]]$CargoArgs) {
    $full = (Get-CargoArgs $CargoArgs) + '--message-format=json'
    $old = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    Push-Location $SrcDir
    try {
        $lines = @(& cargo @full 2>$null)
        $code = $LASTEXITCODE
    } finally {
        Pop-Location
        $ErrorActionPreference = $old
    }
    if ($code -ne 0) { throw "cargo build --message-format=json завершился с кодом $code" }
    $msgs = @($lines | Where-Object { $_ -match '^\{' -and $_ -match '#skia-bindings@' } | ForEach-Object { $_ | ConvertFrom-Json } |
        Where-Object { $_.package_id -match '#skia-bindings@' })
    $lib = @($msgs | Where-Object { $_.reason -eq 'compiler-artifact' -and $_.target.kind -contains 'lib' })
    $run = @($msgs | Where-Object { $_.reason -eq 'build-script-executed' })
    if ($lib.Count -ne 1 -or $run.Count -ne 1) { throw "Сборка skia-bindings не определена: библиотек $($lib.Count), запусков build.rs $($run.Count), нужно по одному" }
    $output = Join-Path (Split-Path $run[0].out_dir) 'output'
    if (-not (Test-Path $output)) { throw "Нет вывода build.rs skia-bindings: $output" }
    [pscustomobject]@{ Features = @($lib[0].features); OutDir = $run[0].out_dir; Output = $output }
}

# Skia: собранное из исходников (OUT_DIR skia-bindings) -> архив формата skia-binaries в кэше по хешу SKIA_GN_ARGS и
# признаков; следующие сборки берут его через SKIA_BINARIES_URL=file://… (env.ps1).
function Save-SkiaCache([string[]]$CargoArgs) {
    $build = Get-SkiaBuild $CargoArgs
    $output = $build.Output
    # Ключ — из признаков, с которыми cargo собрал крейт сейчас; он же должен следовать из Cargo.toml (env.ps1).
    if (-not $build.Features) { throw "cargo не назвал признаков skia-bindings ($output)" }
    $key = Get-SkiaKey $build.Features
    if ($key -ne $SkiaKey) { throw "Skia собрана с ключом '$key', а по crates\gfx\Cargo.toml ожидался '$SkiaKey'" }
    $text = Get-Content -Raw $output
    if ($text -match 'DOWNLOAD AND INSTALL SUCCEEDED') { Set-Status 'skia-cache' "взято из кэша: $SkiaCacheDir ($key)"; return $false }
    $outDir = Join-Path $build.OutDir 'skia'
    $files = @(Get-ChildItem -Path $outDir -File | Where-Object { $_.Extension -eq '.lib' -or $_.Name -in 'bindings.rs', 'icudtl.dat' })
    if (-not ($files | Where-Object Name -eq 'bindings.rs')) { throw "Нет bindings.rs в $outDir" }
    $stage = Join-Path $Root 'tmp\skia-pack'
    if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
    $bin = Join-Path $stage 'skia-binaries'
    New-Item -ItemType Directory -Force -Path $bin | Out-Null
    foreach ($f in $files) { Copy-Item $f.FullName $bin }
    Set-Content -Path (Join-Path $bin 'key.txt') -Value $key -Encoding ascii -NoNewline
    Set-Content -Path (Join-Path $bin 'gn-args.txt') -Value $env:SKIA_GN_ARGS -Encoding utf8
    $archive = Join-Path $SkiaCacheDir "skia-binaries-$key.tar.gz"
    Invoke-Logged 'natives' (Join-Path $env:WINDIR 'System32\tar.exe') @('-czf', "$archive.part", '-C', $stage, 'skia-binaries')
    Move-Item "$archive.part" $archive -Force
    Remove-Item -Recurse -Force $stage
    Set-Content -Path "$archive.sha256" -Value ('{0}  {1}' -f (Get-Sha256 $archive), (Split-Path -Leaf $archive)) -Encoding ascii
    Set-Status 'skia-cache' ("готово: {0} ({1} файлов: {2})" -f $archive, $files.Count, (($files | ForEach-Object Name) -join ' '))
    return $true
}

# BoringSSL: библиотеки из каталога cmake btls-sys и заголовки -> <корень>\cache\boringssl (BORING_BSSL_PATH, env.ps1).
function Save-BoringCache {
    if ($env:BORING_BSSL_PATH) { Set-Status 'boringssl-cache' "взято из кэша: $env:BORING_BSSL_PATH"; return }
    $buildRoot = Join-Path $env:CARGO_TARGET_DIR "$Triple\dist\build"
    $libs = @{}
    foreach ($name in 'crypto.lib', 'ssl.lib') {
        $pick = Get-ChildItem -Path $buildRoot -Recurse -File -Filter $name -ErrorAction SilentlyContinue |
            Where-Object { $_.FullName -match '\\btls-sys-[^\\]+\\out\\build\\' } |
            Sort-Object @{ e = { $_.FullName -match '\\Release\\' }; Descending = $true },
                        @{ e = { $_.LastWriteTime }; Descending = $true } | Select-Object -First 1
        if (-not $pick) { throw "Нет $name btls-sys в $buildRoot" }
        $libs[$name] = $pick.FullName
    }
    $part = "$BoringCache.part"
    if (Test-Path $part) { Remove-Item -Recurse -Force $part }
    New-Item -ItemType Directory -Force -Path (Join-Path $part 'lib') | Out-Null
    foreach ($name in $libs.Keys) { Copy-Item $libs[$name] (Join-Path $part "lib\$name") }
    Copy-Item -Recurse (Join-Path $BoringSrc 'include') (Join-Path $part 'include')
    Set-Content -Path (Join-Path $part 'REVISION') -Value $boringRev -Encoding ascii
    if (Test-Path $BoringCache) { Remove-Item -Recurse -Force $BoringCache }
    Move-Item $part $BoringCache
    Set-Status 'boringssl-cache' ("готово: {0} ({1})" -f $BoringCache, (($libs.Values) -join ', '))
}

# Исходники Skia в коротком <корень>\sk: копия skia из крейта skia-bindings (без externals), если его build.rs её уже
# скачал, иначе тот же архив с GitHub; и свежая git-sync-deps.
# Идемпотентно: метка .untra-synced; после обрыва git-sync-deps запускается снова (он дозагружает недостающее).
function Step-SkiaSource {
    if (-not $SkiaCrate) { throw 'Нет крейта skia-bindings (Cargo.lock / реестр cargo): cargo fetch' }
    $stampFile = Join-Path $SkiaSrc '.untra-synced'
    if (Test-Path $stampFile) {
        if ((Get-Content -Raw $stampFile).Trim() -eq $SkiaCrate.Stamp) { return }
        Set-Status 'skia-src' ("метка '{0}' != '{1}': sk пересоздаётся" -f (Get-Content -Raw $stampFile).Trim(), $SkiaCrate.Stamp)
        Remove-Item -Recurse -Force $SkiaSrc
    }
    $crateSkia = Join-Path $SkiaCrate.Dir 'skia'
    # Cargo.toml: символьная ссылка src\ports\fontations\Cargo.toml (для bazel) на NTFS без привилегии не создаётся.
    if (Test-Path (Join-Path $crateSkia 'DEPS')) {
        Set-Status 'skia-src' "копия $crateSkia -> $SkiaSrc"
        $rc = Join-Path $env:WINDIR 'System32\robocopy.exe'
        & $rc $crateSkia $SkiaSrc /E /XF Cargo.toml /XD (Join-Path $crateSkia 'third_party\externals') /NFL /NDL /NJH /NJS /NP | Out-Null
        if ($LASTEXITCODE -ge 8) { throw "robocopy завершился с кодом $LASTEXITCODE" }
    } else {
        # В пакете crates.io исходников Skia нет: архив того же тега и без infra, как в build.rs крейта (binary_cache/download.rs).
        $tag = Get-TomlValue (Join-Path $SkiaCrate.Dir 'Cargo.toml') 'package.metadata' 'skia'
        if (-not $tag) { throw "Нет [package.metadata] skia в $($SkiaCrate.Dir)\Cargo.toml" }
        $url = "https://codeload.github.com/rust-skia/skia/tar.gz/$tag"
        Set-Status 'skia-src' "загрузка $url -> $SkiaSrc"
        $tgz = Join-Path $env:TMP "skia-$tag.tar.gz"
        Invoke-Logged 'skia-src' (Join-Path $env:WINDIR 'System32\curl.exe') ($CurlArgs + @('-o', $tgz, $url))
        New-Item -ItemType Directory -Force -Path $SkiaSrc | Out-Null
        Invoke-Logged 'skia-src' (Join-Path $env:WINDIR 'System32\tar.exe') @('-xzf', $tgz, '-C', $SkiaSrc, '--strip-components=1',
            '--exclude', "skia-$tag/infra", '--exclude', "skia-$tag/src/ports/fontations/Cargo.toml")
        Remove-Item $tgz -Force
    }
    $env:GIT_SYNC_DEPS_PATH = 'DEPS'
    $env:GIT_SYNC_DEPS_SKIP_EMSDK = '1'
    Invoke-Logged 'skia-src' $env:PYTHON @('tools/git-sync-deps') $SkiaSrc
    foreach ($need in 'bin\gn.exe', 'third_party\externals\harfbuzz\src\hb.hh', 'third_party\externals\icu\source\common\unicode\utypes.h') {
        if (-not (Test-Path (Join-Path $SkiaSrc $need))) { throw "После git-sync-deps нет $need в $SkiaSrc" }
    }
    Set-Content -Path $stampFile -Value $SkiaCrate.Stamp -Encoding ascii
    Set-Status 'skia-src' 'готово'
    . $EnvPs1 -Root $Root -Repo $SrcDir
}

function Step-Natives {
    if (-not $env:SKIA_GN_ARGS) { throw 'SKIA_GN_ARGS пуст: нет packaging\skia-gn-args.txt в исходниках (ADR 105)' }
    if (-not $env:SKIA_SOURCE_DIR -and -not $skiaCached) { Step-SkiaSource }
    Assert-SkiaLocal
    Assert-BoringSource
    Set-Status 'natives' "начало: Skia ($env:SKIA_BINARIES_URL) и BoringSSL (BORING_BSSL_PATH='$env:BORING_BSSL_PATH')"
    $pkgs = '-p', 'untra-gfx', '-p', 'untra-net'
    Invoke-Cargo 'natives' $pkgs
    if ((Save-SkiaCache $pkgs) -contains $true) {
        # Проверка ключа: теперь Skia должна подтянуться из только что уложенного архива (SKIA_SOURCE_DIR снят env.ps1).
        . $EnvPs1 -Root $Root -Repo $SrcDir
        if ($env:SKIA_SOURCE_DIR) { throw 'Архив Skia не принят env.ps1 (нет .sha256 или чужая версия)' }
        Invoke-Cargo 'natives' $pkgs
        $last = (Get-SkiaBuild $pkgs).Output
        if ((Get-Content -Raw $last) -notmatch 'DOWNLOAD AND INSTALL SUCCEEDED') {
            Get-ChildItem $SkiaCacheDir -Filter "skia-binaries-$SkiaKey.tar.gz*" | Remove-Item -Force
            throw "Skia не взялась из уложенного архива (ключ не тот): $last"
        }
        Set-Status 'skia-cache' 'архив проверен: сборка взяла его из кэша'
    }
    Save-BoringCache
    Set-Status 'natives' 'готово'
}

# Движок — cdylib пакета $EnginePackage (ADR 130), загрузчик — untra-launcher (cargo-имя бинарника
# untra-launcher.exe: имя untra занято untra-cli); в поставке они называются untra.exe и untra.dll.
$EnginePackage = 'untra-engine'
$Shipped = @(
    @{ Built = 'untra-launcher.exe'; Name = 'untra.exe' },
    @{ Built = 'untra_engine.dll';   Name = 'untra.dll' }
)

# Архив V8 и файл привязок из релиза Untra: версия и суммы — versions.toml [v8.windows].
function Get-V8Release([string]$Version) {
    $own = "Собрать V8 самому: packaging\windows\v8.ps1 -Root $Root (или `$env:V8_FROM_SOURCE = '1' и повторить); свой файл — RUSTY_V8_ARCHIVE и RUSTY_V8_SRC_BINDING_PATH"
    $r = Get-V8ReleaseInfo
    if ($r.version -ne $Version) { throw "V8: в Cargo.lock крейт v8 $Version, а готовый архив и его суммы в versions.toml [v8.windows] — для '$($r.version)'. $own" }
    foreach ($k in 'url', 'tag', 'sha256_lib_gz', 'sha256_lib', 'sha256_binding') { if (-not $r[$k]) { throw "V8: в versions.toml [v8.windows] нет $k. $own" } }
    $base = if ($V8ReleaseUrl) { $V8ReleaseUrl.TrimEnd('/') } else { "$($r.url)/releases/download/$($r.tag)" }
    $gzPart = "$V8Lib.gz.part"
    $parts = $gzPart, "$V8Lib.part", "$V8Binding.part"
    $files = @(
        @{ Name = (Split-Path -Leaf $V8Binding); Part = "$V8Binding.part"; Sum = $r.sha256_binding },
        @{ Name = (Split-Path -Leaf $V8Lib) + '.gz'; Part = $gzPart; Sum = $r.sha256_lib_gz }
    )
    Set-Status 'v8' "начало: готовый архив V8 $Version из $base"
    try {
        foreach ($f in $files) {
            $url = "$base/$($f.Name)"
            try { Invoke-Logged 'v8-release' 'curl.exe' ($CurlArgs + @('-o', $f.Part, $url)) }
            catch { throw "V8: не скачан ${url}: $($_.Exception.Message). $own" }
            $have = Get-Sha256 $f.Part
            if ($have -ne $f.Sum) { throw "V8: sha256 $url не совпадает: $have, нужен $($f.Sum). $own" }
        }
        $in = [IO.File]::OpenRead($gzPart)
        try {
            $gz = New-Object IO.Compression.GZipStream ($in, [IO.Compression.CompressionMode]::Decompress)
            $out = [IO.File]::Create("$V8Lib.part")
            try { $gz.CopyTo($out) } finally { $out.Dispose(); $gz.Dispose() }
        } finally { $in.Dispose() }
        $have = Get-Sha256 "$V8Lib.part"
        if ($have -ne $r.sha256_lib) { throw "V8: sha256 распакованного $(Split-Path -Leaf $V8Lib) не совпадает: $have, нужен $($r.sha256_lib). $own" }
        Save-V8Cache $Version $have $r.sha256_binding $base
    } finally {
        foreach ($p in $parts) { if (Test-Path $p) { Remove-Item $p -Force } }
    }
    Set-Status 'v8' "готово: $V8Lib (sha256 $have)"
}

# Локальный файл библиотеки за RUSTY_V8_ARCHIVE пользователя; $null — адрес, его скачает build.rs крейта. Смысл значений —
# как в build.rs: файл (.lib или .gz), каталог с файлами под именами релиза или http(s)-адрес.
function Get-V8UserFile {
    if ($V8UserArchive -cmatch '^https?:') { return $null }
    # build.rs работает из каталога крейта: относительный путь он понял бы иначе.
    foreach ($p in $V8UserArchive, $env:RUSTY_V8_SRC_BINDING_PATH) { if ($p -and -not [IO.Path]::IsPathRooted($p)) { throw "V8: нужен полный путь, а не '$p'" } }
    $file = $V8UserArchive
    if (Test-Path -LiteralPath $file -PathType Container) {
        $plain = Join-Path $file (Split-Path -Leaf $V8Lib)
        $file = if (Test-Path -LiteralPath "$plain.gz" -PathType Leaf) { "$plain.gz" } else { $plain }
    }
    if (-not (Test-Path -LiteralPath $file -PathType Leaf)) { throw "V8: нет файла '$file' (RUSTY_V8_ARCHIVE)" }
    return $file
}

# Берёт V8 из кэша (-Built — только свою сборку); иначе возвращает, чем кэш не годится. Замок на чтение: сборкам, которым
# кэш годен, ждать друг друга незачем.
function Use-V8Ready([switch]$Built) {
    [void](Lock-V8Cache -Shared)
    try {
        $fault = if ($Built) { Get-V8BuiltFault } else { Get-V8CacheFault }
        if (-not $fault) { Use-V8Cache }
        return $fault
    } finally { Unlock-V8Cache }
}

# Порядок: RUSTY_V8_ARCHIVE, V8_FROM_SOURCE=1, кэш, архив из релиза. Перехода от одного к другому при ошибке нет.
function Resolve-V8 {
    if ($V8UserArchive) {
        [void](Get-V8UserFile)
        $binding = $env:RUSTY_V8_SRC_BINDING_PATH
        if ($binding -and -not (Test-Path -LiteralPath $binding -PathType Leaf)) { throw "V8: нет файла '$binding' (RUSTY_V8_SRC_BINDING_PATH)" }
        # Для этой цели крейт v8 привязок не несёт; в каталоге RUSTY_V8_ARCHIVE его build.rs ищет их сам.
        if (-not $binding -and -not $env:RUSTY_V8_SRC_BINDING_URL) {
            $name = Split-Path -Leaf $V8Binding
            if (Test-Path -LiteralPath $V8UserArchive -PathType Container) {
                if (-not (Test-Path -LiteralPath (Join-Path $V8UserArchive $name) -PathType Leaf)) { throw "V8: в каталоге '$V8UserArchive' (RUSTY_V8_ARCHIVE) нет файла привязок ${name}: положить его туда или задать RUSTY_V8_SRC_BINDING_PATH" }
            } elseif (-not $env:RUSTY_V8_MIRROR) { throw 'V8: к RUSTY_V8_ARCHIVE нужен файл привязок той же сборки: RUSTY_V8_SRC_BINDING_PATH' }
        }
        Set-Status 'v8' "RUSTY_V8_ARCHIVE пользователя: $V8UserArchive"
        return
    }
    $version = Get-LockVersion 'v8'
    if (-not $version) { throw "Нет крейта v8 в $SrcDir\Cargo.lock" }
    if ($V8FromSource) {
        # На время сборки замок отпущен: его берёт сам v8.ps1 и под ним снова решает, нужна ли она.
        $fault = Use-V8Ready -Built
        if ($fault) {
            Set-Status 'v8' "V8_FROM_SOURCE: сборка из исходников (v8.ps1): $fault"
            # Отдельный процесс: v8.ps1 меняет под себя CARGO_TARGET_DIR, LIBCLANG_PATH и другие переменные.
            & { $ErrorActionPreference = 'Continue'
                & powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'v8.ps1') -Root $Root -Version $version -Toolchain (Get-ToolchainVersion) | Out-Host }
            if ($LASTEXITCODE -ne 0) { throw "v8.ps1 завершился с кодом $LASTEXITCODE (журналы: $Root\logs)" }
            $fault = Use-V8Ready -Built
            if ($fault) { throw "v8.ps1 прошёл, а годного кэша V8 нет: $fault" }
        }
    } elseif (Use-V8Ready) {
        # Чтение отпущено, запись берётся заново; пока её ждали, кэш могла наполнить другая сборка — проверка повторяется.
        [void](Lock-V8Cache)
        try {
            $fault = Get-V8CacheFault
            if ($fault) {
                Set-Status 'v8' "кэш не используется: $fault"
                Get-V8Release $version
            }
            Use-V8Cache
        } finally { Unlock-V8Cache }
    }
    Set-Status 'v8' "кэш: $V8Lib"
}

function Step-Cli {
    Resolve-V8
    Assert-SkiaLocal
    Assert-BoringSource
    # Skia взята из кэша, а исходников sk нет или их метка чужая. До замка: загрузка долгая и заново подключает env.ps1.
    if (-not $env:UNTRA_ICU_DATA) { Step-SkiaSource }
    if (-not $V8UserArchive) {
        # До конца сборки кэш держится на чтение: другая сборка его не заменит. Замена до этого места видна по суммам.
        [void](Lock-V8Cache -Shared)
        $fault = Get-V8CacheFault
        if ($fault) { throw "V8: кэш изменился во время сборки: $fault" }
        Use-V8Cache
    }
    Set-Status 'cli' "начало: V8 $env:RUSTY_V8_ARCHIVE"
    if (-not (Select-String -Path (Join-Path $SrcDir 'Cargo.lock') -Pattern ('^name = "' + [regex]::Escape($EnginePackage) + '"$') -Quiet)) {
        throw "В клоне нет пакета $EnginePackage (cdylib движка, untra.dll): поставка Windows без движка невозможна (ADR 130)"
    }
    # Одна и та же строка версии сборки в обоих модулях: загрузчик сверяет её с DLL до передачи управления.
    $env:UNTRA_BUILD_ID = (& $git -C $SrcDir rev-parse --short=12 HEAD)
    if ($LASTEXITCODE -ne 0 -or -not $env:UNTRA_BUILD_ID) { throw "Не получен хеш коммита клона $SrcDir для UNTRA_BUILD_ID" }
    $v8File = if ($V8UserArchive) { Get-V8UserFile } else { $V8Lib }
    if ($v8File) { Assert-V8Icu $v8File }
    Assert-IcuData $env:UNTRA_ICU_DATA
    Invoke-Cargo 'cli' @('-p', 'untra-launcher', '-p', $EnginePackage)
    $dist = Join-Path $env:CARGO_TARGET_DIR "$Triple\dist"
    if (-not $v8File) { Assert-V8Icu (Join-Path $dist 'gn_out\obj\rusty_v8.lib') }   # RUSTY_V8_ARCHIVE — адрес: файл есть только после сборки
    $outDir = Join-Path $Root 'out'
    New-Item -ItemType Directory -Force -Path $outDir | Out-Null
    # Оба файла обязательны: старый untra.dll рядом с новым untra.exe — отказ загрузчика по версии.
    foreach ($f in $Shipped) {
        if (-not (Test-Path (Join-Path $dist $f.Built))) { throw "Нет $($f.Built) в ${dist}: сборка $($f.Name) не удалась, поставка без неё невозможна" }
    }
    Install-Pair $dist $outDir
    foreach ($f in $Shipped) {
        $dst = Join-Path $outDir $f.Name
        Set-Status 'cli' ("готово: {0} ({1:N0} Б)" -f $dst, (Get-Item $dst).Length)
    }
}

# Замена пары: копии рядом, проверка, что оба прежних файла свободны, и только потом переименования. Сбой посреди
# замены возвращает прежнюю пару. Две замены не атомарны: обрыв питания между ними оставит *.old и *.part.
function Install-Pair([string]$From, [string]$OutDir) {
    $pair = @(foreach ($f in $Shipped) {
        $dst = Join-Path $OutDir $f.Name
        Copy-Item -LiteralPath (Join-Path $From $f.Built) -Destination "$dst.part" -Force -ErrorAction Stop
        [pscustomobject]@{ Dst = $dst; Part = "$dst.part"; Old = "$dst.old"; Placed = $false }
    })
    foreach ($p in $pair) {
        if (-not (Test-Path -LiteralPath $p.Dst)) { continue }
        # Образ работающего процесса на запись не открывается, хотя переименовать его Windows позволяет.
        try { [IO.File]::Open($p.Dst, 'Open', 'ReadWrite', 'None').Dispose() }
        catch { throw "Файл $($p.Dst) занят или закрыт для записи, прежняя пара не тронута: $($_.Exception.Message)" }
    }
    foreach ($p in $pair) { if (Test-Path -LiteralPath $p.Old) { Remove-Item -LiteralPath $p.Old -Force -ErrorAction Stop } }
    try {
        foreach ($p in $pair) { if (Test-Path -LiteralPath $p.Dst) { Move-Item -LiteralPath $p.Dst -Destination $p.Old -ErrorAction Stop } }
        foreach ($p in $pair) { Move-Item -LiteralPath $p.Part -Destination $p.Dst -ErrorAction Stop; $p.Placed = $true }
    } catch {
        $why = $_.Exception.Message
        $lost = @()
        foreach ($p in $pair) {
            try {
                if ($p.Placed) { Remove-Item -LiteralPath $p.Dst -Force -ErrorAction Stop }
                if (Test-Path -LiteralPath $p.Old) { Move-Item -LiteralPath $p.Old -Destination $p.Dst -ErrorAction Stop }
            } catch { $lost += "$($p.Dst): $($_.Exception.Message)" }
        }
        if ($lost) { throw "Пара не заменена ($why), и прежняя возвращена не вся: $($lost -join '; ')" }
        throw "Пара не заменена, прежняя возвращена: $why"
    }
    foreach ($p in $pair) { if (Test-Path -LiteralPath $p.Old) { Remove-Item -LiteralPath $p.Old -Force -ErrorAction Stop } }
}

# Таблица `dumpbin /exports`: «ordinal hint RVA имя», без имени — «ordinal RVA [NONAME]», переадресация — без RVA.
# Count — число функций из заголовка таблицы: в untra.dll номера идут подряд, и расхождение с Names означает непрочитанные строки (у DLL с пропусками номеров оно обычно).
function Read-Exports([string[]]$Lines) {
    $names = @(foreach ($l in $Lines) {
        if ($l -match '^\s+\d+\s+[0-9A-F]+\s+[0-9A-F]{8}\s+(\S+)' -or $l -match '^\s+\d+\s+[0-9A-F]{8}\s+(\[NONAME\])' -or
            $l -match '^\s+\d+\s+[0-9A-F]+\s+(\S+)\s+\(forwarded') { $Matches[1] }
    })
    $count = if (($Lines -join "`n") -match '(\d+) number of functions') { [int]$Matches[1] } else { -1 }
    [pscustomobject]@{ Names = $names; Count = $count }
}

# Проверка поставки из каталога out (вне WSL); итог — <корень>\out\check.txt.
function Step-Check {
    $outDir = Join-Path $Root 'out'
    $exe = Join-Path $outDir 'untra.exe'
    $dll = Join-Path $outDir 'untra.dll'
    foreach ($f in @($exe, $dll)) { if (-not (Test-Path $f)) { throw "Нет $f" } }
    $refProfile = Join-Path $SrcDir 'crates\profile\examples\windows-x64-cft157-ref.json'
    $work = Join-Path $outDir 'check'
    New-Item -ItemType Directory -Force -Path $work | Out-Null
    $report = Join-Path $outDir 'check.txt'
    Set-Content -Path $report -Value ('check {0} {1}' -f (Get-Date -Format o), $exe) -Encoding utf8
    $script:failed = 0
    function Test-Cmd([string]$Name, [string[]]$CmdArgs, [string]$Expect = '') {
        $old = $ErrorActionPreference; $ErrorActionPreference = 'Continue'
        $sw = [Diagnostics.Stopwatch]::StartNew()
        $out = & $exe @CmdArgs 2>&1 | ForEach-Object { "$_" }
        $code = $LASTEXITCODE
        $sw.Stop()
        $ErrorActionPreference = $old
        $first = ($out | Select-Object -First 3) -join ' | '
        Add-Content -Path $report -Value ("{0}: код {1}, {2} мс: {3}" -f $Name, $code, $sw.ElapsedMilliseconds, $first) -Encoding utf8
        if ($code -ne 0) { $script:failed++ }
        elseif ($Expect -and -not (($out -join "`n") -match $Expect)) {
            $script:failed++
            Add-Content -Path $report -Value ("  ПРОВАЛ {0}: в выводе нет /{1}/" -f $Name, $Expect) -Encoding utf8
        }
    }
    $ver = Get-TomlValue (Join-Path $SrcDir 'crates\cli\Cargo.toml') 'package' 'version'
    if (-not $ver) { throw 'Нет [package] version в crates\cli\Cargo.toml клона: нечего сверять с --version' }
    $verRe = [regex]::Escape($ver)
    $siteRe = if ($CheckUrl -eq 'https://example.com/') { 'Example Domain' } else { '' }
    Push-Location $outDir
    try {
        Test-Cmd 'version (холодный)' @('--version') $verRe
        Test-Cmd 'version' @('--version') $verRe
        Test-Cmd 'profile new' @('profile', 'new', '--seed', '1', '-o', (Join-Path $work 'new.json'))
        Test-Cmd 'profile check new' @('profile', 'check', (Join-Path $work 'new.json'))
        Test-Cmd 'profile check ref --host' @('profile', 'check', $refProfile, '--host')
        Test-Cmd 'fetch' @('fetch', $CheckUrl, '--profile', $refProfile, '--mode', 'request', '--dump', 'html') $siteRe   # text отдаёт только абзац: заголовка «Example Domain» в нём нет
        Test-Cmd 'run' @('run', $CheckUrl, '--profile', $refProfile, '--fonts-dir', (Join-Path $env:WINDIR 'Fonts'),
            '--eval', "document.title + ' | ' + navigator.platform") $siteRe   # без двойных кавычек: Windows PowerShell 5.1 их съедает
        Test-Cmd 'пояса ICU' @('run', (Join-Path $SrcDir 'crates\engine\tests\icu_tz.html'), '--eval', 'check()') 'icu tz ok'
    } finally { Pop-Location }
    # Окно --show: отдельным процессом, чтобы его типы и переменные не оставались в этапе; код — число провалов.
    $old = $ErrorActionPreference; $ErrorActionPreference = 'Continue'
    $oldEnc = [Console]::OutputEncoding; [Console]::OutputEncoding = [Text.Encoding]::UTF8   # иначе вывод читается в OEM
    $showOut = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $SrcDir 'packaging\windows\show-check.ps1') -Exe $exe -Profile $refProfile -Work (Join-Path $work 'show') 2>&1 | ForEach-Object { "$_" }
    $showCode = $LASTEXITCODE
    [Console]::OutputEncoding = $oldEnc
    $ErrorActionPreference = $old
    Add-Content -Path $report -Value (@("окно --show: провалов $showCode") + @($showOut | ForEach-Object { "  $_" })) -Encoding utf8
    if ($showCode -ne 0) { $script:failed++ }
    $size = (Get-Item $exe).Length
    $dllSize = (Get-Item $dll).Length
    $icu = Test-Path (Join-Path $outDir 'icudtl.dat')
    Add-Content -Path $report -Value ("размер: untra.exe {0:N0} Б, untra.dll {1:N0} Б; icudtl.dat рядом: {2}" -f $size, $dllSize, $icu) -Encoding utf8
    # Один пакет данных ICU (ADR 116): заголовок — размер, 0xda27, на 12-м байте CmnD; ToCP там же — пустая заглушка Skia.
    $dllBytes = [IO.File]::ReadAllBytes($dll)
    $dllText = [Text.Encoding]::GetEncoding(28591).GetString($dllBytes)
    $packs = @([regex]::Matches($dllText, '\xDA\x27[\s\S]{8}CmnD') | ForEach-Object {
        $at = $_.Index - 2
        [BitConverter]::ToInt32($dllBytes, $at + [BitConverter]::ToUInt16($dllBytes, $at))
    })
    $stubs = [regex]::Matches($dllText, '\xDA\x27[\s\S]{8}ToCP').Count
    Add-Content -Path $report -Value ("пакеты ICU в untra.dll: {0} (записей: {1}), заглушек: {2}" -f $packs.Count, ($packs -join ', '), $stubs) -Encoding utf8
    if ($icu -or $packs.Count -ne 1 -or $stubs -ne 0) {
        Add-Content -Path $report -Value 'ПРОВАЛ: нужен ровно один пакет данных ICU внутри untra.dll, без заглушки и без icudtl.dat рядом' -Encoding utf8
        $script:failed++
    }
    if ($size -ge 1MB) {
        Add-Content -Path $report -Value 'ПРОВАЛ: untra.exe (загрузчик) не меньше 1 МиБ' -Encoding utf8
        $script:failed++
    }
    # Без DLL рядом загрузчик отказывает понятно и ненулевым кодом (проверка на настоящем untra.exe).
    $lone = Join-Path $work 'nodll'
    New-Item -ItemType Directory -Force -Path $lone | Out-Null
    Copy-Item $exe (Join-Path $lone 'untra.exe') -Force
    $old = $ErrorActionPreference; $ErrorActionPreference = 'Continue'
    $loneOut = & (Join-Path $lone 'untra.exe') --version 2>&1 | ForEach-Object { "$_" }
    $loneCode = $LASTEXITCODE
    $ErrorActionPreference = $old
    Add-Content -Path $report -Value ("без untra.dll: код {0}: {1}" -f $loneCode, ($loneOut -join ' | ')) -Encoding utf8
    if ($loneCode -eq 0 -or -not (($loneOut -join "`n") -match 'untra\.dll')) {
        Add-Content -Path $report -Value 'ПРОВАЛ: без untra.dll загрузчик не дал ненулевой код и понятное сообщение' -Encoding utf8
        $script:failed++
    }
    $vs = & (Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe') -latest -property installationPath
    $dumpbin = Get-ChildItem -Path (Join-Path $vs 'VC\Tools\MSVC') -Recurse -Filter dumpbin.exe -ErrorAction SilentlyContinue |
        Where-Object { $_.FullName -match '\\Hostx64\\x64\\' } | Select-Object -First 1
    if (-not $dumpbin) {
        Add-Content -Path $report -Value 'DLL не проверены: нет dumpbin.exe (VC\Tools\MSVC\*\bin\Hostx64\x64) — ПРОВАЛ' -Encoding utf8
        $script:failed++
    } else {
        foreach ($img in @($exe, $dll)) {
            $deps = & $dumpbin.FullName /nologo /dependents $img | Where-Object { $_ -match '^\s+\S+\.dll\s*$' } | ForEach-Object { $_.Trim() }
            Add-Content -Path $report -Value ('DLL {0}: {1}' -f (Split-Path $img -Leaf), ($deps -join ' ')) -Encoding utf8
            if ($deps | Where-Object { $_ -match '^(VCRUNTIME|MSVCP|api-ms-win-crt)' }) { $script:failed++ }
        }
        # Главный поток работает на стеке из заголовка загрузчика: 1 МиБ, как у прежнего untra.exe (SPEC крейта launcher).
        $stack = (& $dumpbin.FullName /nologo /headers $exe | Select-String -Pattern '^\s*([0-9A-Fa-f]+) size of stack reserve' | Select-Object -First 1)
        $stackBytes = if ($stack) { [Convert]::ToInt64($stack.Matches[0].Groups[1].Value, 16) } else { -1 }
        Add-Content -Path $report -Value ('стек untra.exe: {0} Б' -f $stackBytes) -Encoding utf8
        if ($stackBytes -ne 1048576) { $script:failed++ }
        $exp = Read-Exports @(& $dumpbin.FullName /nologo /exports $dll)
        $names, $count = $exp.Names, $exp.Count
        $contract = @('untra_abi_version', 'untra_version', 'untra_main')
        # cdylib выставляет каждый #[no_mangle] зависимостей: крейт v8 (temporal_rs_, diplomat_, v8__,
        # v8_inspector__, crdtp__, rusty_v8_) и мост консоли untra-js-core. Всё остальное — лишнее.
        # CrashForExceptionInNonABICompliantCodeRange: V8 объявляет его extern "C" __declspec(dllexport)
        # (src/diagnostics/unwinding-info-win64.cc) — обработчик исключений в коде V8, на который по имени ссылаются
        # данные раскрутки стека встроенных функций.
        $known = '^(temporal_rs_|diplomat_|v8__|v8_inspector__|crdtp__|rusty_v8_)\w+$|^untra_console_call$|^CrashForExceptionInNonABICompliantCodeRange$'
        $missing = @($contract | Where-Object { $names -cnotcontains $_ })
        $extra = @($names | Where-Object { $contract -cnotcontains $_ -and $_ -cnotmatch $known })
        Add-Content -Path $report -Value ('экспорты untra.dll: всего {0}, прочитано {1}, из зависимостей {2}' -f $count, $names.Count, ($names.Count - $extra.Count - $contract.Count + $missing.Count)) -Encoding utf8
        if ($missing) { Add-Content -Path $report -Value "ПРОВАЛ: в untra.dll нет экспортов $($missing -join ' ')" -Encoding utf8; $script:failed++ }
        if ($extra) { Add-Content -Path $report -Value "ПРОВАЛ: лишние экспорты untra.dll: $($extra -join ' ')" -Encoding utf8; $script:failed++ }
        if ($count -ne $names.Count) { Add-Content -Path $report -Value 'ПРОВАЛ: таблица экспортов прочитана не целиком' -Encoding utf8; $script:failed++ }
    }
    Get-Content $report | Write-Host
    Set-Status 'check' ("готово: провалов {0}, отчёт {1}" -f $script:failed, $report)
    if ($script:failed) { throw "Проверка: провалов $script:failed" }
}

# Версия ICU у Skia (skia-safe в crates\gfx\Cargo.toml) и в имени icudt78_dat в crates\engine\src\lib.rs (ADR 116).
$SkiaIcu = '78'

# Библиотека V8 должна ждать пакет данных ICU той же версии: icudt78_dat определяет движок. При другой версии компоновка
# молча взяла бы V8 его собственный пакет — второй в dll и с другими поясами. Версия — из таблицы символов архива (член «/»).
function Assert-V8Icu([string]$Lib) {
    if (-not $Lib -or -not (Test-Path -LiteralPath $Lib -PathType Leaf)) { throw "ICU: нет библиотеки V8 '$Lib' (RUSTY_V8_ARCHIVE)" }
    $latin = [Text.Encoding]::GetEncoding(28591)
    $stream = [IO.File]::OpenRead($Lib)
    if ($stream.ReadByte() -eq 0x1f -and $stream.ReadByte() -eq 0x8b) {
        $stream.Position = 0
        $stream = New-Object IO.Compression.GZipStream ($stream, [IO.Compression.CompressionMode]::Decompress)
    } else { $stream.Position = 0 }
    $reader = New-Object IO.BinaryReader ($stream) -ErrorAction Stop
    try {
        $head = [regex]::Match($latin.GetString($reader.ReadBytes(68)), '\A!<arch>\n/ {15}[\s\S]{32}([0-9]+) *`\n\z')
        if (-not $head.Success) { throw "ICU: $Lib — не архив с таблицей символов" }
        $size = [int]$head.Groups[1].Value
        $table = $reader.ReadBytes($size)
    } finally { $reader.Dispose() }
    if ($table.Length -ne $size) { throw "ICU: $Lib оборван: таблица символов $($table.Length) Б из $size" }
    $found = @([regex]::Matches($latin.GetString($table), '(?<![^\0])icudt([0-9]*)[^\0]*_dat(?![^\0])') |
        ForEach-Object { $_.Groups[1].Value } | Sort-Object -Unique)
    if ($found.Count -ne 1 -or -not $found[0]) { throw "ICU: в $Lib нужен один символ icudt<версия>_dat, найдено версий $($found.Count): '$($found -join "', '")'" }
    if ($found[0] -ne $SkiaIcu) {
        throw "ICU: в V8 $Lib версия $($found[0]), а у Skia и пакета движка ${SkiaIcu}: V8 его не возьмёт. Нужны V8 и skia-safe с одной версией ICU; затем поправить SkiaIcu здесь и icudt${SkiaIcu}_dat в crates\engine\src\lib.rs"
    }
    Set-Status 'cli' "ICU: в библиотеке V8 версия $($found[0]), как у Skia"
}

# icudtl.dat из Chrome for Testing 157.0.8103.78, tzdata 2026e (одинаков в linux64 и win64). При смене Chrome — обновить.
$IcuDataSha256 = 'e1ed8f674bb8449731b79cae956042da59f9ecbd37c8d3f86586a22b4836e5b2'

# Пакет данных ICU движка — ровно тот, что у Chrome: версия ICU в имени записей не меняется вместе с tzdata.
function Assert-IcuData([string]$Path) {
    if (-not $Path -or -not (Test-Path -LiteralPath $Path -PathType Leaf)) { throw "ICU: нет пакета данных '$Path' (UNTRA_ICU_DATA): он берётся из исходников Skia $SkiaSrc" }
    $have = Get-Sha256 $Path
    if ($have -ne $IcuDataSha256) {
        throw "ICU: пакет $Path не как у Chrome 157 (tzdata 2026e): sha256 $have, нужен $IcuDataSha256. Сменилась Skia или Chrome — сверить с icudtl.dat нужного Chrome и обновить IcuDataSha256"
    }
    Set-Status 'cli' 'ICU: пакет данных как у Chrome 157'
}

# V8_FROM_SOURCE — как env_bool в build.rs крейта. На время сборки снимается: V8 собирает v8.ps1, а не build.rs из реестра.
$v8SourceEnv = $env:V8_FROM_SOURCE
$V8FromSource = $v8SourceEnv -cin 'true', '1', 'yes'
try {
    Remove-Item Env:V8_FROM_SOURCE -ErrorAction SilentlyContinue
    switch ($Stage) {
        'fetch'   { Step-Fetch }
        'v8'      { Resolve-V8 }
        'natives' { Step-Natives }
        'cli'     { Step-Cli }
        'check'   { Step-Check }
        'all'     { Step-Fetch; . $EnvPs1 -Root $Root -Repo $SrcDir; Resolve-V8; Step-Natives; . $EnvPs1 -Root $Root -Repo $SrcDir; Step-Cli; Step-Check }
    }
} catch {
    Set-Failure $Stage $_
    throw
} finally {
    Unlock-V8Cache -All
    if ($v8SourceEnv) { $env:V8_FROM_SOURCE = $v8SourceEnv }
}
