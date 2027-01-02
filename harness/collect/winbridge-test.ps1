# Функции уборки из winbridge.ps1 на безвредных процессах (спящий powershell): ни Chrome, ни E:.
# Список процессов подставной, описатели и завершение — настоящие. Код 1 — есть расхождения.
param([Parameter(Mandatory)][string]$Script)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$ast = [Management.Automation.Language.Parser]::ParseFile($Script, [ref]$null, [ref]$null)
foreach ($f in $ast.FindAll({ param($n) $n -is [Management.Automation.Language.FunctionDefinitionAst] }, $true)) { Invoke-Expression $f.Extent.Text }
$Chrome = (Get-Process -Id $PID).Path; $Udd = 'X:\ref-chrome-1-2'
$script:bad = 0; $script:all = @()
function Check([string]$name, $got, $want) { if ("$got" -ne "$want") { $script:bad++; [Console]::WriteLine("${name}: $got, нужно $want") } }
function New-Sleeper { $p = Start-Process -FilePath $Chrome -ArgumentList '-NoProfile', '-Command', 'Start-Sleep 120' -WindowStyle Hidden -PassThru; [void]$p.Handle; $script:all += $p; $p }
function Row($p, [string]$cmd, $born = $p.StartTime, [string]$exe = $Chrome, [int]$parent = 0) {
    [pscustomobject]@{ ProcessId = $p.Id; ParentProcessId = $parent; ExecutablePath = $exe; CommandLine = $cmd; CreationDate = $born } }
# очередной список; последний повторяется
function Get-CimInstance { $i = [Math]::Min($script:n, $script:lists.Count - 1); $script:n++; if ($null -eq $script:lists[$i]) { throw 'списка нет' }; $script:lists[$i] }
function Run($lists, $root) { $script:n = 0; $script:lists = $lists; , @(Stop-Chrome $root) }
$ours = "--type=gpu-process --user-data-dir=$Udd"
try {
    # завершённый процесс навсегда остался в списке — это не живой Chrome
    $p = New-Sleeper
    Check 'завершён, но в списке' (Run @(, @(Row $p $ours))).Count 0
    Check 'завершён на деле' $p.WaitForExit(0) $true
    # браузер вышел сам до уборки
    Check 'браузер уже вышел' (Run @(, @()) $p).Count 0
    # дочерний, появившийся вторым списком, закрыт; чужой путь и чужой профиль не тронуты
    $a = New-Sleeper; $b = New-Sleeper; $x = New-Sleeper; $y = New-Sleeper
    $alien = @((Row $x $ours $x.StartTime 'C:\owner\chrome.exe'), (Row $y '--user-data-dir=X:\other'))
    Check 'новый дочерний' (Run @((@(Row $a $ours) + $alien), (@(Row $b $ours) + $alien))).Count 0
    Check 'новый дочерний вышел' $b.WaitForExit(0) $true
    Check 'чужие живы' "$($x.WaitForExit(0)) $($y.WaitForExit(0))" 'False False'
    # дочерний без профиля в командной строке узнаётся по родителю
    $a = New-Sleeper; $b = New-Sleeper
    Check 'дерево' (Run @(, @((Row $b '--type=utility' $b.StartTime $Chrome $a.Id))) $a).Count 0
    Check 'дерево вышло' "$($a.WaitForExit(0)) $($b.WaitForExit(0))" 'True True'
    # pid достался другому процессу: время создания не то — не завершать
    Check 'чужой pid' (Run @(, @(Row $x $ours $x.StartTime.AddHours(-1)))).Count 0
    Check 'чужой pid жив' $x.WaitForExit(0) $false
    # процесс старше «родителя»: pid родителя раньше был у другого — не дочерний
    $a = New-Sleeper
    Check 'старше родителя' (Run @(, @((Row $x '--type=utility' $x.StartTime $Chrome $a.Id))) $a).Count 0
    Check 'старше родителя: чужой жив, браузер вышел' "$($x.WaitForExit(0)) $($a.WaitForExit(0))" 'False True'
    # описатель не взят ни разу: по голому pid не завершать, в отчёте — незакрытый с причиной
    $open = ${function:Open-Own}
    function Start-Sleep { }
    function Open-Own($c) { $e = New-Own $c.ProcessId 'gpu-process' $c.CreationDate $null; $e.Open = 'отказ-описателя'; $e }
    $left = Run @(, @(Row $x $ours))
    Check 'без описателя — не закрыт' $left.Count 1
    Check 'без описателя жив' $x.WaitForExit(0) $false
    Check 'без описателя: причина' ((Format-Own $left[0]) -like '*описатель: отказ-описателя, завершение: пропущено*') $true
    # описатель взят только на третьем круге: пропущенные круги завершению не мешают
    $a = New-Sleeper; $script:k = 0
    function Open-Own($c) { if ($script:k++ -lt 2) { New-Own $c.ProcessId 'gpu-process' $c.CreationDate $null } else { & $open $c } }
    Check 'описатель с третьего круга' (Run @(, @(Row $a $ours))).Count 0
    Check 'описатель с третьего круга: вышел' "$($a.WaitForExit(0)) $($script:k)" 'True 3'
    Set-Item function:Open-Own $open
    # список не получен: браузер завершается, но «закрыто» не объявляется
    $a = New-Sleeper; $said = $null
    try { [void](Run @(, $null) $a) } catch { $said = "$_" }
    Check 'без списка — отказ' $said 'списка нет'
    Check 'без списка браузер вышел' $a.WaitForExit(5000) $true
    # завершение не принято: процесс жив, причина в записи
    $deny = [pscustomobject]@{ HasExited = $false }
    $deny | Add-Member ScriptMethod WaitForExit { param($ms) $false }
    $deny | Add-Member ScriptMethod Kill { throw 'отказ-проверка' }
    function Open-Own($c) { $e = New-Own $c.ProcessId 'gpu-process' $c.CreationDate $deny; $e }
    # из списка он пропал, но события выхода не было
    $left = Run @(@(Row $y $ours), @())
    Check 'живой вне списка' $left.Count 1
    Check 'непринятое завершение дольше не ждут' $script:n 21
    Check 'причина записана' ((Format-Own $left[0]) -like '*завершение: *отказ-проверка*HasExited False*') $true
    # завершение принято, а выход задерживает ввод-вывод: ждать дольше 20 кругов, но не без конца
    $slow = [pscustomobject]@{ HasExited = $true; Left = 60 }
    $slow | Add-Member ScriptMethod WaitForExit { param($ms) $this.Left--; $this.Left -lt 0 }
    $slow | Add-Member ScriptMethod Kill { }
    function Open-Own($c) { New-Own $c.ProcessId 'browser' $c.CreationDate $slow }
    Check 'выход задержан — дождались' (Run @(, @(Row $y $ours))).Count 0
    Check 'выход задержан — больше 20 кругов' ($script:n -gt 21) $true
    $slow.Left = [int]::MaxValue; $script:n = 0; $script:lists = @(, @(Row $y $ours))
    Check 'не вышел за срок — не закрыт' @(Stop-Chrome $null 1000).Count 1
    # само завершение длилось дольше срока: срок выхода отсчитывается после него
    $slow.Left = 60; $slow | Add-Member -Force ScriptMethod Kill { [Threading.Thread]::Sleep(1200) }
    $script:n = 0
    Check 'долгое завершение — дождались' @(Stop-Chrome $null 1000).Count 0
    # выходит сам: завершение отклонено, но код выхода уже есть
    $slow.Left = 60; $slow | Add-Member -Force ScriptMethod Kill { throw 'отказ-проверка' }
    Check 'выходит сам — дождались' (Run @(, @(Row $y $ours))).Count 0
    # новый процесс после 20-го круга, пока ждут умирающего: завершается, а не отказ сразу
    $a = New-Sleeper; $slow.Left = 80; $slow | Add-Member -Force ScriptMethod Kill { }
    function Open-Own($c) { if ($c.ProcessId -eq $a.Id) { & $open $c } else { New-Own $c.ProcessId 'browser' $c.CreationDate $slow } }
    Check 'новый после 20-го круга' (Run (@(1..25 | ForEach-Object { , @(Row $y $ours) }) + , @((Row $y $ours), (Row $a $ours)))).Count 0
    Check 'новый после 20-го круга вышел' $a.WaitForExit(0) $true
    # описатель не взят, потому что процесс уже завершён: ждать, пока не пропадёт из списка
    function Open-Own($c) { $e = New-Own $c.ProcessId 'browser' $c.CreationDate $null; $e.Dying = $true; $e }
    Check 'завершён без описателя — дождались' (Run (@(1..30 | ForEach-Object { , @(Row $y $ours) }) + , @())).Count 0
} finally { foreach ($p in $script:all) { if (-not $p.WaitForExit(0)) { $p.Kill() } } }
exit [int]($script:bad -gt 0)
