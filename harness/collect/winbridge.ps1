# ADR 076: мост CDP для эталона Windows. Запускается из WSL через interop
# (powershell.exe -File), сам запускает настоящий chrome.exe с --remote-debugging-port=0
# и переносит сообщения CDP между своим stdin/stdout (кадры через NUL, как у
# --remote-debugging-pipe) и WebSocket браузера на 127.0.0.1 Windows.
# Аргументы: <chrome.exe> <user-data-dir> [ключи Chrome...] <адрес>
# -Sweep: только уборка процессов и профиля этого запуска (страховка вызывающего, если мост погиб или молчит):
# сначала тот же кадр о состоянии на входе (кто из процессов запуска жив), затем уборка.
# Процессы закрыты — мост пишет кадр {"method":"untra.closed"} и удаляет профиль уже после него:
# при занятом E: удаление длится минуты, вызывающий его не ждёт. Не закрылись за все попытки —
# кадр {"method":"untra.notClosed","params":{"pids":[...],"why":[...]}}, в why — состояние каждого процесса.
# Мост завершается из-за ошибки — до уборки уходит кадр {"method":"untra.error","params":{"why":"..."}}: вызывающий называет причину.
param([Parameter(Mandatory)][string]$Chrome, [Parameter(Mandatory)][string]$Udd, [switch]$Sweep,
      [Parameter(ValueFromRemainingArguments)][string[]]$Extra)
$ErrorActionPreference = 'Stop'
# адрес первой вкладки передаёт вызывающий последним ключом, как при запуске на других ОС
# Песочница сетевого сервиса (LPAC) не запускается с тома без ACL (так было на E: — exFAT: «Sandbox cannot
# access executable»): сервис падает, Chrome перезапускает его без песочницы, а первая навигация
# теряется. Сразу без неё — то же состояние без падения; на сеть и страницу это не влияет (ADR 076).
# Chrome берёт только последний --disable-features: имена из $Extra вливаются в общий ключ.
$feat = @('NetworkServiceSandbox'); $rest = @()
foreach ($a in $Extra) {
    if ($a -like '--disable-features=*') { $feat += $a.Substring(19).Split(',') } else { $rest += $a }
}
$args2 = @('--remote-debugging-port=0', "--user-data-dir=$Udd",
    ('--disable-features=' + ($feat -join ','))) + $rest
$quoted = $args2 | ForEach-Object { if ($_ -match '\s') { '"' + $_ + '"' } else { $_ } }
# Уборка — только процессы этого запуска: тот же chrome.exe и этот --user-data-dir в командной
# строке (его получают и дочерние процессы Chrome) либо родитель из уже взятых. Установленный в системе Chrome сюда не попадает.
# Запись о процессе держит описатель, взятый до завершения: пока он открыт, pid не достанется другому.
function New-Own([int]$id, [string]$type, $born, $proc) {
    [pscustomobject]@{ Id = $id; Type = $type; Born = $born; Proc = $proc; Gone = $false; Listed = $true; Open = 'взят'; Kill = 'не было'; Dying = $false }
}
function Open-Own($c) {
    $type = if (-not $c.CommandLine) { 'тип неизвестен' } elseif ($c.CommandLine -match '--type=([\w-]+)') { $Matches[1] } else { 'browser' }
    $e = New-Own $c.ProcessId $type $c.CreationDate $null
    try {
        $p = [Diagnostics.Process]::GetProcessById($e.Id)
        [void]$p.get_Handle() # не свойство: его ошибку PowerShell глотает
        # между списком и описателем pid мог достаться другому процессу: его не трогаем
        if ([Math]::Abs(($p.StartTime - $c.CreationDate).TotalMilliseconds) -gt 10) { $p.Dispose(); $e.Gone = $true } else { $e.Proc = $p }
    } catch [ArgumentException] { $e.Gone = $true # процесса с таким pid уже нет
    } catch [InvalidOperationException] { $e.Dying = $true; $e.Open = $_.Exception.GetBaseException().Message # завершён, но ещё в списке
    } catch { $e.Open = $_.Exception.GetBaseException().Message }
    $e
}
# Дополняет $own (pid -> запись) по списку процессов и возвращает живых
function Update-Own([hashtable]$own) {
    $pat = '*' + [Management.Automation.WildcardPattern]::Escape($Udd) + '*'
    foreach ($e in $own.Values) { $e.Listed = $false }
    $list = @(Get-CimInstance Win32_Process -Filter "Name='chrome.exe'" | Where-Object {
        $up = $own[[int]$_.ParentProcessId]
        $_.ExecutablePath -eq $Chrome -and ($_.CommandLine -like $pat -or
            # родитель создан позже «дочернего» — его pid раньше принадлежал другому процессу
            ($up -and $up.Proc -and $_.CreationDate -ge $up.Born)) })
    foreach ($c in $list) {
        $id = [int]$c.ProcessId; $was = $own[$id]
        if (-not $was -or -not $was.Proc) {
            $own[$id] = Open-Own $c
            if ($was -and $was.Born -eq $c.CreationDate) { $own[$id].Kill = $was.Kill }
        }
        $own[$id].Listed = $true
    }
    @($own.Values | Where-Object { Test-Live $_ })
}
# Жив — пока не наступило событие выхода; без описателя судить можно только по списку
function Test-Live($e) {
    if ($e.Gone) { return $false }
    if ($e.Proc) { return -not $e.Proc.WaitForExit(0) }
    $e.Listed
}
# Без описателя не завершаем: pid мог достаться чужому процессу. Следующий круг берёт описатель заново.
function Stop-Own($e) {
    if ($e.Kill -eq 'принято') { return } # второй вызов на умирающем процессе — «отказ в доступе», он затёр бы запись
    if (-not $e.Proc) { $e.Kill = 'пропущено, нет описателя'; return }
    try {
        $e.Proc.Kill()
        $e.Kill = 'принято'; $e.Dying = $true
    } catch {
        $e.Kill = $_.Exception.GetBaseException().Message
        if ($e.Proc.HasExited) { $e.Dying = $true } # выходит сам: завершать его уже нельзя, остаётся дождаться
    }
}
# $root — процесс браузера, если его запускал этот мост. Возвращает записи тех, кто не вышел за все попытки.
function Stop-Chrome($root, [int]$DyingMs = 90000) {
    $own = @{}
    if ($root) { $own[$root.Id] = New-Own $root.Id 'browser' $root.StartTime $root }
    # срок выхода — от последнего завершения, принятого или отклонённого уже выходящим процессом: под чужой записью на E: сам Kill длится десятки секунд
    $since = [Diagnostics.Stopwatch]::StartNew()
    $all = [Diagnostics.Stopwatch]::StartNew(); $list = 0; $kill = 0
    for ($t = 0; ; $t++) {
        $sw = [Diagnostics.Stopwatch]::StartNew()
        # списка нет — браузер всё равно завершается, а кадра не будет
        try { $live = @(Update-Own $own) } catch { if ($root) { Stop-Own $own[$root.Id] }; throw }
        $list += $sw.ElapsedMilliseconds
        # завершение принято, а событие выхода ядро отдаёт после ввода-вывода: под чужой записью на E: это десятки секунд
        # появившегося после 20-го круга, пока срок не вышел, сначала надо завершить
        $wait = $live.Count -and -not @($live | Where-Object { -not $_.Dying -and $_.Kill -ne 'не было' }).Count -and $since.ElapsedMilliseconds -lt $DyingMs
        if ($live.Count -eq 0 -or ($t -ge 20 -and -not $wait)) {
            if ($all.ElapsedMilliseconds -gt 5000) { Write-Err "уборка $($all.ElapsedMilliseconds) мс, кругов ${t}: списки $list мс, завершение $kill мс" }
            return $live
        }
        $sw.Restart()
        # браузер первым: дочерние порождает он
        foreach ($e in ($live | Sort-Object { $_.Type -ne 'browser' })) {
            $was = $e.Dying; Stop-Own $e
            if ($e.Dying -and -not $was) { $since.Restart() }
        }
        $kill += $sw.ElapsedMilliseconds; $sw.Restart()
        foreach ($e in $live) {
            $ms = [int][Math]::Max(0, 250 - $sw.ElapsedMilliseconds)
            if ($e.Proc) { [void]$e.Proc.WaitForExit($ms) } else { Start-Sleep -Milliseconds $ms }
        }
    }
}
# Почему не закрыт: завершение не принято; принято, а потоки ждут (Executive, PageIn — ввод-вывод); родился позже остальных
function Format-Own($e) {
    $exited = if ($e.Proc) { try { $e.Proc.HasExited } catch { '?' } } else { '?' }
    $born = if ($e.Born) { $e.Born.ToUniversalTime().ToString('HH:mm:ss.fff') + 'Z' } else { '?' }
    $threads = try {
        $th = @([Diagnostics.Process]::GetProcessById($e.Id).Threads)
        $by = $th | Group-Object { if ("$($_.ThreadState)" -eq 'Wait') { "$($_.WaitReason)" } else { "$($_.ThreadState)" } }
        "$($th.Count) [" + (($by | ForEach-Object { "$($_.Name) $($_.Count)" }) -join ', ') + ']'
    } catch { $_.Exception.GetBaseException().Message }
    "$($e.Id) $($e.Type): создан $born, описатель: $($e.Open), завершение: $($e.Kill), HasExited $exited, в списке $($e.Listed), потоков $threads"
}
# Последний кадр: закрыто всё или кто остался и почему. Причины — и в журнал
function Write-End($left) {
    $frame = '{"method":"untra.closed"}'
    if ($left.Count) {
        $why = @($left | ForEach-Object { Format-Own $_ })
        foreach ($w in $why) { Write-Err "chrome.exe не закрыт, pid $w" }
        $frame = ConvertTo-Json -Compress -Depth 4 @{ method = 'untra.notClosed'; params = @{ pids = @($left | ForEach-Object { $_.Id }); why = $why } }
    }
    Write-Frame $frame
}
function Write-Frame([string]$frame) {
    try {
        $b = [Text.Encoding]::UTF8.GetBytes($frame + [char]0)
        $o = [Console]::OpenStandardOutput(); $o.Write($b, 0, $b.Length); $o.Flush()
    } catch { } # вызывающий уже вышел
}
# Кодировка консоли Windows не UTF-8, поэтому байтами
function Write-Err([string]$s) {
    try {
        $b = [Text.Encoding]::UTF8.GetBytes("$((Get-Date).ToUniversalTime().ToString('s'))Z ${Udd}: $s`n")
        $e = [Console]::OpenStandardError(); $e.Write($b, 0, $b.Length); $e.Flush()
    } catch { }
}
# Удаляет только каталог профиля, созданный сборщиком (имя `ref-chrome-<pid>-<нс>`, `ref-net-chrome-…`).
# Файлы освобождаются не сразу после выхода процессов.
function Remove-Profile {
    if ((Split-Path -Leaf $Udd) -notmatch '^ref-(net-)?chrome-\d+-\d+$') { return }
    for ($t = 0; $t -lt 40 -and [IO.Directory]::Exists($Udd); $t++) {
        try { [IO.Directory]::Delete($Udd, $true) } catch { $why = $_.Exception.GetBaseException().Message; Start-Sleep -Milliseconds 250 }
    }
    if ([IO.Directory]::Exists($Udd)) { Write-Err "профиль не удалён за $t попыток: $why" }
}
# DevToolsActivePort Chrome пишет не атомарно: файл бывает занят или ещё неполон
function Read-Port([string]$f) {
    try {
        $fs = [IO.File]::Open($f, 'Open', 'Read', 'ReadWrite, Delete')
        try { $t = (New-Object IO.StreamReader($fs)).ReadToEnd() } finally { $fs.Dispose() }
        return , @($t -split "`r?`n" | Where-Object { $_ })
    } catch { return , @() }
}
if ($Sweep) {
    Write-End @(Update-Own @{})
    $left = @(Stop-Chrome)
    foreach ($e in $left) { Write-Err "chrome.exe не закрыт, pid $(Format-Own $e)" }
    $code = [int]($left.Count -gt 0)
    Remove-Profile
    exit $code
}
$code = 0
$proc = $null
try {
    $proc = Start-Process -FilePath $Chrome -ArgumentList $quoted -PassThru
    [void]$proc.Handle # описатель сразу, пока pid точно наш
    $portFile = Join-Path $Udd 'DevToolsActivePort'
    $deadline = (Get-Date).AddSeconds(60)
    $lines = @()
    while ($lines.Count -lt 2) {
        if ($proc.HasExited) { throw "нет DevToolsActivePort: chrome.exe вышел, код $($proc.ExitCode)" }
        if ((Get-Date) -gt $deadline) { throw 'нет DevToolsActivePort за 60 с, chrome.exe ещё жив' }
        Start-Sleep -Milliseconds 100
        if (Test-Path -LiteralPath $portFile) { $lines = Read-Port $portFile }
    }
    $ws = New-Object System.Net.WebSockets.ClientWebSocket
    $ws.Options.KeepAliveInterval = [TimeSpan]::Zero
    $ws.ConnectAsync([Uri]("ws://127.0.0.1:$($lines[0])$($lines[1])"), [Threading.CancellationToken]::None).Wait()
    $stdin = [Console]::OpenStandardInput()
    $stdout = [Console]::OpenStandardOutput()
    $none = [Threading.CancellationToken]::None
    $inBuf = New-Object byte[] 65536
    $wsBuf = New-Object byte[] 1048576
    $pending = New-Object System.IO.MemoryStream
    $msg = New-Object System.IO.MemoryStream
    $readTask = $stdin.ReadAsync($inBuf, 0, $inBuf.Length)
    $recvTask = $ws.ReceiveAsync([ArraySegment[byte]]$wsBuf, $none)
    while ($true) {
        # закрытие сокета Chrome после Browser.close сюда не доходит — смотрим на сам процесс
        $i = [Threading.Tasks.Task]::WaitAny(@($readTask, $recvTask), 500)
        if ($i -lt 0) { if ($proc.HasExited) { break } else { continue } }
        if ($i -eq 0) {
            $n = $readTask.Result
            if ($n -le 0) { break }
            for ($k = 0; $k -lt $n; $k++) {
                if ($inBuf[$k] -eq 0) {
                    $seg = [ArraySegment[byte]]::new($pending.ToArray())
                    $ws.SendAsync($seg, [System.Net.WebSockets.WebSocketMessageType]::Text, $true, $none).Wait()
                    $pending.SetLength(0)
                } else { $pending.WriteByte($inBuf[$k]) }
            }
            $readTask = $stdin.ReadAsync($inBuf, 0, $inBuf.Length)
        } else {
            $r = $recvTask.Result
            if ($r.MessageType -eq [System.Net.WebSockets.WebSocketMessageType]::Close) { break }
            $msg.Write($wsBuf, 0, $r.Count)
            if ($r.EndOfMessage) {
                $msg.WriteByte(0)
                $bytes = $msg.ToArray()
                $stdout.Write($bytes, 0, $bytes.Length)
                $stdout.Flush()
                $msg.SetLength(0)
            }
            $recvTask = $ws.ReceiveAsync([ArraySegment[byte]]$wsBuf, $none)
        }
    }
} catch {
    $code = 1
    $why = $_.Exception.GetBaseException().Message
    Write-Err $why
    Write-Frame (ConvertTo-Json -Compress @{ method = 'untra.error'; params = @{ why = $why } })
} finally {
    # конец stdin (вызывающий закрыл или умер), ошибка или выход Chrome — дерево закрывается всегда
    $left = @(Stop-Chrome $proc)
    if ($left.Count) { $code = 1 }
    Write-End $left
    Remove-Profile
    foreach ($e in $left) { Write-Err "pid $($e.Id) после уборки профиля: $(if (Test-Live $e) { 'жив' } else { 'вышел сам' })" }
    # незавершённое чтение stdin иначе держит процесс
    [Environment]::Exit($code)
}
