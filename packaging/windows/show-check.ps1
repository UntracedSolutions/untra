# Проверка окна `--show` на поставке (этап check в build.ps1): окно настоящее, картинка страницы в нём есть, курсор — в точке
# клика. Отдельно: show-check.ps1 -Exe <untra.exe> -Profile <профиль.json> -Work <каталог>. Код выхода — число провалов.
# С -Trace — только замер этапов окна (UNTRA_SHOW_TRACE) на анимации: снимков окна нет, их запись исказила бы числа.
param(
    [Parameter(Mandatory)] [string]$Exe,
    [Parameter(Mandatory)] [string]$Profile,
    [Parameter(Mandatory)] [string]$Work,
    [int]$Port = 29471,  # ниже диапазона временных портов Linux (32768+): их через wslrelay занимают тесты в WSL
    [switch]$Trace
)
Set-StrictMode -Version 2
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8
Add-Type -AssemblyName System.Drawing
Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;
using System.Drawing;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;
using System.Text;
public static class ShowCheck {
    delegate bool EnumProc(IntPtr hwnd, IntPtr arg);
    [StructLayout(LayoutKind.Sequential)] struct RECT { public int L, T, R, B; }
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc cb, IntPtr arg);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowTextW(IntPtr hwnd, StringBuilder text, int max);
    [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr hwnd, out RECT r);
    [DllImport("user32.dll")] static extern bool PrintWindow(IntPtr hwnd, IntPtr dc, uint flags);
    [DllImport("user32.dll")] static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] static extern bool PostMessageW(IntPtr hwnd, uint msg, IntPtr w, IntPtr l);
    public static void DpiAware() { SetProcessDPIAware(); }
    // Видимое окно процесса с заголовком «Untra…»; IntPtr.Zero — такого нет.
    public static IntPtr Find(int pid) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((h, a) => {
            uint p; GetWindowThreadProcessId(h, out p);
            if (p != (uint)pid || !IsWindowVisible(h) || !Title(h).StartsWith("Untra")) return true;
            found = h; return false;
        }, IntPtr.Zero);
        return found;
    }
    public static string Title(IntPtr h) { var s = new StringBuilder(1024); GetWindowTextW(h, s, 1024); return s.ToString(); }
    public static void Close(IntPtr h) { PostMessageW(h, 0x0010, IntPtr.Zero, IntPtr.Zero); }
    [StructLayout(LayoutKind.Sequential)] struct MONITORINFO { public int Size; public RECT Monitor, Work; public uint Flags; }
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr hwnd, out RECT r);
    [DllImport("user32.dll")] static extern bool IsZoomed(IntPtr hwnd);
    [DllImport("user32.dll")] static extern IntPtr MonitorFromWindow(IntPtr hwnd, uint flags);
    [DllImport("user32.dll")] static extern bool GetMonitorInfoW(IntPtr monitor, ref MONITORINFO info);
    [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr hwnd, IntPtr after, int x, int y, int w, int h, uint flags);
    [DllImport("user32.dll")] static extern IntPtr SendMessageW(IntPtr hwnd, uint msg, IntPtr w, ref RECT r);
    [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
    public static bool Front(IntPtr h) { return GetForegroundWindow() == h; }
    // Клиентская область, окно с рамкой, рабочая область монитора, развёрнуто ли.
    public static int[] Sizes(IntPtr h) {
        RECT c, o; var m = new MONITORINFO(); m.Size = Marshal.SizeOf(typeof(MONITORINFO));
        if (!GetClientRect(h, out c) || !GetWindowRect(h, out o) || !GetMonitorInfoW(MonitorFromWindow(h, 2), ref m)) return new int[7];
        return new int[] { c.R, c.B, o.R - o.L, o.B - o.T, m.Work.R - m.Work.L, m.Work.B - m.Work.T, IsZoomed(h) ? 1 : 0 };
    }
    // Тянет правый край, как мышь: система спрашивает окно WM_SIZING и ставит размер, который оно вернуло.
    public static void Drag(IntPtr h, int dx) {
        RECT r; GetWindowRect(h, out r); r.R += dx;
        SendMessageW(h, 0x0214, new IntPtr(2), ref r);
        SetWindowPos(h, IntPtr.Zero, r.L, r.T, r.R - r.L, r.B - r.T, 0x0014);
    }
    // Размер без WM_SIZING: так его меняет привязка к краю экрана.
    public static void Snap(IntPtr h, int w, int hh) { SetWindowPos(h, IntPtr.Zero, 0, 0, w, hh, 0x0016); }
    public static void Command(IntPtr h, int sc) { PostMessageW(h, 0x0112, new IntPtr(sc), IntPtr.Zero); }
    // Размер картинки, поля слева, сверху, справа и снизу до страницы (rgb или метка), ширина и высота метки, её отступ
    // от правого и нижнего края.
    public static int[] Fit(string path, int rgb, int mark) {
        using (var src = new Bitmap(path))
        using (var bmp = src.Clone(new Rectangle(0, 0, src.Width, src.Height), PixelFormat.Format32bppArgb)) {
            int w = bmp.Width, h = bmp.Height;
            var d = bmp.LockBits(new Rectangle(0, 0, w, h), ImageLockMode.ReadOnly, PixelFormat.Format32bppArgb);
            var px = new int[w * h];
            for (int y = 0; y < h; y++) Marshal.Copy(new IntPtr(d.Scan0.ToInt64() + (long)y * d.Stride), px, y * w, w);
            bmp.UnlockBits(d);
            int l = w, t = h, r = -1, b = -1, ml = w, mt = h, mr = -1, mb = -1;
            for (int y = 0; y < h; y++) for (int x = 0; x < w; x++) {
                bool m = Same(px[y * w + x], mark);
                if (!m && !Same(px[y * w + x], rgb)) continue;
                if (x < l) l = x; if (x > r) r = x; if (y < t) t = y; if (y > b) b = y;
                if (m) { if (x < ml) ml = x; if (x > mr) mr = x; if (y < mt) mt = y; if (y > mb) mb = y; }
            }
            return new int[] { w, h, l, t, w - 1 - r, h - 1 - b, mr - ml + 1, mb - mt + 1, w - 1 - mr, h - 1 - mb };
        }
    }
    // Клиентская область окна так, как её показывает система (PW_CLIENTONLY | PW_RENDERFULLCONTENT).
    public static bool Capture(IntPtr h, string path) {
        RECT r; if (!GetClientRect(h, out r) || r.R <= 0 || r.B <= 0) return false;
        using (var bmp = new Bitmap(r.R, r.B, PixelFormat.Format32bppArgb)) {
            bool ok;
            using (var g = Graphics.FromImage(bmp)) { IntPtr dc = g.GetHdc(); ok = PrintWindow(h, dc, 3); g.ReleaseHdc(dc); }
            if (ok) bmp.Save(path, ImageFormat.Png);
            return ok;
        }
    }
    // Страница залита одним цветом: её прямоугольник — границы этого цвета, курсор — всё чужое около точки (fx, fy) в долях
    // страницы. Ответ: ширина и высота страницы, чужих точек рядом с ожидаемым местом, чужих точек у проверочного места.
    public static int[] Look(string path, int rgb, double fx, double fy, double cx, double cy) {
        using (var src = new Bitmap(path))
        using (var bmp = src.Clone(new Rectangle(0, 0, src.Width, src.Height), PixelFormat.Format32bppArgb)) {
            int w = bmp.Width, h = bmp.Height;
            var d = bmp.LockBits(new Rectangle(0, 0, w, h), ImageLockMode.ReadOnly, PixelFormat.Format32bppArgb);
            var px = new int[w * h];
            for (int y = 0; y < h; y++) Marshal.Copy(new IntPtr(d.Scan0.ToInt64() + (long)y * d.Stride), px, y * w, w);
            bmp.UnlockBits(d);
            int l = w, t = h, r = -1, b = -1;
            for (int y = 0; y < h; y++) for (int x = 0; x < w; x++) if (Same(px[y * w + x], rgb)) {
                if (x < l) l = x; if (x > r) r = x; if (y < t) t = y; if (y > b) b = y;
            }
            if (r < 0) return new int[] { 0, 0, 0, 0 };
            int pw = r - l + 1, ph = b - t + 1;
            return new int[] { pw, ph, Near(px, w, h, rgb, l + (int)(fx * pw), t + (int)(fy * ph)), Near(px, w, h, rgb, l + (int)(cx * pw), t + (int)(cy * ph)) };
        }
    }
    static bool Same(int p, int rgb) {
        return Math.Abs(((p >> 16) & 255) - ((rgb >> 16) & 255)) <= 3 && Math.Abs(((p >> 8) & 255) - ((rgb >> 8) & 255)) <= 3 && Math.Abs((p & 255) - (rgb & 255)) <= 3;
    }
    static int Near(int[] px, int w, int h, int rgb, int x0, int y0) {
        int n = 0;
        for (int y = Math.Max(0, y0 - 12); y < Math.Min(h, y0 + 13); y++) for (int x = Math.Max(0, x0 - 12); x < Math.Min(w, x0 + 13); x++) if (!Same(px[y * w + x], rgb)) n++;
        return n;
    }
}
'@
[ShowCheck]::DpiAware()
$failed = 0
$rgb = 0x3060C0
$mark = 0x20A040   # метка 40x40 в правом нижнем углу: обрезанная страница её теряет
$markup = '<!doctype html><title>show-check</title><style>html{background:#3060c0}i{position:fixed;right:0;bottom:0;width:40px;height:40px;background:#20a040}</style>show-text<i></i>'
function Say([bool]$Ok, [string]$Name, [string]$Text) {
    if (-not $Ok) { $script:failed++ }
    Write-Output ('{0}{1}: {2}' -f $(if ($Ok) { '' } else { 'ПРОВАЛ ' }), $Name, $Text)
}
function Start-Untra([string[]]$CmdArgs, [string]$Dump, [string]$ExitMs, [string]$Var = 'UNTRA_SHOW_DUMP') {
    if (Test-Path $Dump) { Remove-Item -Recurse -Force $Dump }
    New-Item -ItemType Directory -Force -Path $Dump | Out-Null
    Set-Item "Env:$Var" $Dump
    if ($ExitMs) { $env:UNTRA_SHOW_EXIT_MS = $ExitMs }
    try {
        $p = Start-Process -FilePath $Exe -ArgumentList ($CmdArgs | ForEach-Object { '"' + $_ + '"' }) -PassThru -NoNewWindow `
            -RedirectStandardOutput "$Dump.out" -RedirectStandardError "$Dump.err"
        $null = $p.Handle   # без этого ExitCode после выхода пуст
        return $p
    } finally { Remove-Item "Env:$Var", Env:UNTRA_SHOW_EXIT_MS -ErrorAction SilentlyContinue }
}
function Wait-Window($Proc, [string]$Want) {
    $until = [DateTime]::UtcNow.AddSeconds(15); $title = ''
    while ([DateTime]::UtcNow -lt $until -and -not $Proc.HasExited) {
        $h = [ShowCheck]::Find($Proc.Id)
        if ($h -ne [IntPtr]::Zero) { $title = [ShowCheck]::Title($h); if ($title -like $Want) { return @{ Handle = $h; Title = $title } } }
        Start-Sleep -Milliseconds 50
    }
    return @{ Handle = [IntPtr]::Zero; Title = $title }
}
function Last-Dump([string]$Dump) {
    Get-ChildItem $Dump -Filter *.png -Recurse | Sort-Object LastWriteTimeUtc, Name | Select-Object -Last 1
}
# Картинка $Path — вся страница $Vw x $Vh без полей и искажения; пустая строка — да, иначе что не так.
function Test-Fit([string]$Path, [int]$Vw, [int]$Vh) {
    $f = [ShowCheck]::Fit($Path, $rgb, $mark); $k = $f[0] / $Vw
    $script:fit = "$($f[0])x$($f[1]) при странице ${Vw}x$Vh, поля $($f[2..5] -join ',')"
    if (($f[2..5] | Measure-Object -Maximum).Maximum -ne 0) { return 'поля' }
    if ([Math]::Abs($f[1] - $Vh * $k) -gt 1) { return 'пропорции не страницы' }
    if ([Math]::Abs($f[6] - 40 * $k) -gt 2 -or [Math]::Abs($f[7] - 40 * $k) -gt 2 -or $f[8] -ne 0 -or $f[9] -ne 0) { return "страница обрезана: метка $($f[6..9] -join ',')" }
    return ''
}
# Окно показывает всю страницу без полей; новому кадру после смены размера — до 5 с. $Also — что ещё должно быть верно для Sizes.
function Say-Fit([string]$Name, $Handle, [int]$Vw, [int]$Vh, [scriptblock]$Also = { '' }) {
    $path = Join-Path $Work 'show-fit.png'; $until = [DateTime]::UtcNow.AddSeconds(5); $bad = 'окно не снято'; $script:fit = ''
    do {
        Start-Sleep -Milliseconds 200
        if (-not [ShowCheck]::Capture($Handle, $path)) { continue }
        $bad = Test-Fit $path $Vw $Vh
        if (-not $bad) { $bad = & $Also ([ShowCheck]::Sizes($Handle)) }
    } while ($bad -and [DateTime]::UtcNow -lt $until)
    if ($bad) { Copy-Item $path (Join-Path $Work "show-fit-$Name.png") -ErrorAction SilentlyContinue }
    Say (-not $bad) "без полей, $Name" "$script:fit $bad"
}

New-Item -ItemType Directory -Force -Path $Work | Out-Null
if ($Trace) {
    Remove-Item Env:UNTRA_SHOW_DUMP -ErrorAction SilentlyContinue
    $html = Join-Path $Work 'show-trace.html'
    Set-Content -Path $html -Encoding ascii -Value ('<!doctype html><title>show-trace</title><style>i{position:absolute;width:80px;height:80px;background:#3060c0}</style><i id=b></i>' +
        '<script>let n=0;(function f(){b.style.left=(n++%600)+"px";requestAnimationFrame(f)})()</script>')
    $dir = Join-Path $Work 'show-trace'
    $p = Start-Untra @($html, '--show', '--profile', $Profile) $dir '10000' 'UNTRA_SHOW_TRACE'
    if (-not $p.WaitForExit(60000)) { $p.Kill(); Say $false 'замер' 'за 60 с процесс не завершился'; exit $failed }
    $tsv = Get-ChildItem $dir -Filter 'show-*.tsv' | Select-Object -First 1
    if (-not $tsv) { Say $false 'замер' "файла отметок нет: $(Get-Content "$dir.err" -TotalCount 2 -Encoding UTF8)"; exit $failed }
    $lines = @(Get-Content $tsv.FullName -Encoding UTF8)
    $lines -like '#*'
    $painted = @($lines -like "*`tpainted`t*").Count
    Say ($painted -gt 1) 'замер' "картинок на экране $painted, $($tsv.FullName)"
    exit $failed
}
$html = Join-Path $Work 'show.html'
Set-Content -Path $html -Value $markup -Encoding ascii

# 1. Разовая команда: окно с заголовком страницы, картинка, вывод как без --show, код 0 после закрытия.
$dump = Join-Path $Work 'show-page'
$p = Start-Untra @($html, '--show', '--profile', $Profile) $dump '3000'
$win = Wait-Window $p '*show-check*'
Say ($win.Handle -ne [IntPtr]::Zero) 'окно страницы' "заголовок «$($win.Title)»"
if (-not $p.WaitForExit(30000)) { $p.Kill(); Say $false 'выход страницы' 'за 30 с процесс не завершился' }
else { Say ($p.ExitCode -eq 0) 'выход страницы' "код $($p.ExitCode) $(Get-Content "$dump.err" -TotalCount 2 -Encoding UTF8)" }
$png = Last-Dump $dump
if ($png) {
    $v = [ShowCheck]::Look($png.FullName, $rgb, 0.25, 0.25, 0.75, 0.75)
    Say ($v[0] -gt 100 -and $v[1] -gt 100) 'картинка страницы' "$($png.Name), страница $($v[0])x$($v[1])"
} else { Say $false 'картинка страницы' 'снимков окна нет' }
$plain = (& $Exe $html --profile $Profile) -join "`n"
Say ($plain -match 'show-text' -and ((Get-Content "$dump.out") -join "`n") -ceq $plain) 'вывод страницы' 'совпадает с запуском без --show'

# 2. CDP: клик в точку страницы — курсор в ней и в снимке, и в самом окне; закрытие окна сессию не завершает.
$dump = Join-Path $Work 'show-cdp'
$p = Start-Untra @('cdp', '--show', '--profile', $Profile, '--port', "$Port", '--bind', '127.0.0.1') $dump ''
try {
    $base = "http://127.0.0.1:$Port"; $page = $null
    $until = [DateTime]::UtcNow.AddSeconds(15)
    while ([DateTime]::UtcNow -lt $until -and -not $p.HasExited) {
        try { $page = Invoke-RestMethod -Method Put -Uri "$base/json/new?about:blank" -TimeoutSec 5; break } catch { Start-Sleep -Milliseconds 250 }
    }
    if (-not $page) { throw "порт $Port не ответил (процесс вышел: $($p.HasExited)): $(Get-Content "$dump.err" -TotalCount 2 -Encoding UTF8)" }
    $ws = New-Object Net.WebSockets.ClientWebSocket
    $null = $ws.ConnectAsync([Uri]$page.webSocketDebuggerUrl, [Threading.CancellationToken]::None).Wait(5000)
    $script:id = 0
    function Send-Cdp([string]$Method, $Params) {
        $script:id++
        $json = @{ id = $script:id; method = $Method; params = $Params } | ConvertTo-Json -Compress -Depth 6
        $seg = New-Object 'ArraySegment[byte]' (, [Text.Encoding]::UTF8.GetBytes($json))
        if (-not $ws.SendAsync($seg, 'Text', $true, [Threading.CancellationToken]::None).Wait(10000)) { throw "$Method не отправлена" }
        $buf = New-Object byte[] 65536
        while ($true) {
            $text = New-Object IO.MemoryStream
            do {
                $part = $ws.ReceiveAsync((New-Object 'ArraySegment[byte]' (, $buf)), [Threading.CancellationToken]::None)
                if (-not $part.Wait(15000)) { throw "$Method без ответа 15 с" }
                $text.Write($buf, 0, $part.Result.Count)
            } until ($part.Result.EndOfMessage)
            $m = [Text.Encoding]::UTF8.GetString($text.ToArray()) | ConvertFrom-Json
            if ($m.PSObject.Properties['id'] -and $m.id -eq $script:id) {
                if ($m.PSObject.Properties['error']) { throw "${Method}: $($m.error.message)" }
                return $m.result
            }
        }
    }
    $null = Send-Cdp 'Page.navigate' @{ url = 'data:text/html,' + [Uri]::EscapeDataString($markup) }
    $win = Wait-Window $p '*show-check*'
    Say ($win.Handle -ne [IntPtr]::Zero) 'окно cdp' "заголовок «$($win.Title)»"
    Say (-not [ShowCheck]::Front($win.Handle)) 'фокус cdp' 'окно открылось, не забрав его'
    $size = (Send-Cdp 'Runtime.evaluate' @{ expression = 'innerWidth+"x"+innerHeight'; returnByValue = $true }).result.value -split 'x'
    $vw = [int]$size[0]; $vh = [int]$size[1]
    if ($win.Handle -ne [IntPtr]::Zero) {
        $h = $win.Handle
        # Один к одному; не помещается — уменьшено до рабочей области.
        Say-Fit 'начальный размер' $h $vw $vh { param($s) if ($s[2] -gt $s[4] -or $s[3] -gt $s[5]) { 'больше рабочей области' } elseif ($s[0] -lt $vw -and $s[2] -lt $s[4] * 0.9 -and $s[3] -lt $s[5] * 0.9) { 'уменьшено без нужды' } }
        $was = [ShowCheck]::Sizes($h)[0]
        [ShowCheck]::Drag($h, -200)
        Say-Fit 'край мышью' $h $vw $vh { param($s) if ([Math]::Abs($s[0] - ($was - 200)) -gt 2) { "ширина $($s[0]), ждали $($was - 200)" } }
        [ShowCheck]::Snap($h, 700, 300)
        Say-Fit 'размер без мыши' $h $vw $vh
        [ShowCheck]::Command($h, 0xF030)
        Say-Fit 'развернуть' $h $vw $vh { param($s) if (-not $s[6]) { 'не развёрнуто' } elseif ($s[0] -gt $s[4] -or $s[1] -gt $s[5]) { 'больше рабочей области' } elseif ($s[2] -lt $s[4] - 20 -and $s[3] -lt $s[5] - 20) { "не наибольшее: $($s[2])x$($s[3]) из $($s[4])x$($s[5])" } }
        [ShowCheck]::Command($h, 0xF120)
        Say-Fit 'вернуть' $h $vw $vh { param($s) if ($s[6]) { 'осталось развёрнутым' } }
        $was = [ShowCheck]::Sizes($h)[0]
        $null = Send-Cdp 'Emulation.setDeviceMetricsOverride' @{ width = 640; height = 400; deviceScaleFactor = 0; mobile = $false }
        Say-Fit 'другой viewport' $h 640 400 { param($s) if ([Math]::Abs($s[0] - $was) -gt 2) { "ширина $($s[0]), была $was" } }
        $null = Send-Cdp 'Emulation.clearDeviceMetricsOverride' @{}
        Say-Fit 'прежний viewport' $h $vw $vh
        # Туда и обратно: окно возвращается к размеру, с которого ушло, — обычное, развёрнутое, свёрнутое на время смены.
        foreach ($state in 'обычное', 'развёрнутое', 'свёрнутое') {
            if ($state -eq 'развёрнутое') { [ShowCheck]::Command($h, 0xF030); Say-Fit 'развернуть снова' $h $vw $vh { param($s) if (-not $s[6]) { 'не развёрнуто' } } }
            $was = [ShowCheck]::Sizes($h)
            if ($state -eq 'свёрнутое') { [ShowCheck]::Command($h, 0xF020); Start-Sleep -Milliseconds 700 }
            foreach ($v in (1200, 500), (400, 900)) {
                $null = Send-Cdp 'Emulation.setDeviceMetricsOverride' @{ width = $v[0]; height = $v[1]; deviceScaleFactor = 0; mobile = $false }
                if ($state -eq 'свёрнутое') { Start-Sleep -Milliseconds 700 }
                else { Say-Fit "$state, viewport $($v -join 'x')" $h $v[0] $v[1] { param($s) if ($s[2] -gt $s[4] + 20 -or $s[3] -gt $s[5] + 20) { 'больше рабочей области' } } }
            }
            if ($state -eq 'свёрнутое') { [ShowCheck]::Command($h, 0xF120); Say-Fit 'свёрнутое, вернуть' $h 400 900 }
            $null = Send-Cdp 'Emulation.clearDeviceMetricsOverride' @{}
            Say-Fit "$state, прежний viewport" $h $vw $vh { param($s) if ([Math]::Abs($s[0] - $was[0]) -gt 2 -or [Math]::Abs($s[1] - $was[1]) -gt 2) { "размер $($s[0])x$($s[1]), был $($was[0])x$($was[1])" } }
            if ($state -eq 'развёрнутое') { [ShowCheck]::Command($h, 0xF120); Say-Fit 'вернуть снова' $h $vw $vh { param($s) if ($s[6]) { 'осталось развёрнутым' } } }
        }
    }
    $x = [int]([int]$size[0] * 0.25); $y = [int]([int]$size[1] * 0.25)
    foreach ($t in 'mousePressed', 'mouseReleased') { $null = Send-Cdp 'Input.dispatchMouseEvent' @{ type = $t; x = $x; y = $y; button = 'left'; clickCount = 1 } }
    Start-Sleep -Milliseconds 1500   # кольцо и след погасли, остался курсор
    $shot = Join-Path $Work 'show-window.png'
    $shots = @{ 'окно' = $(if ($win.Handle -ne [IntPtr]::Zero -and [ShowCheck]::Capture($win.Handle, $shot)) { $shot } else { $null })
                'снимок' = $(if ($f = Last-Dump $dump) { $f.FullName } else { $null }) }
    foreach ($k in $shots.Keys) {
        if (-not $shots[$k]) { Say $false "курсор, $k" 'картинки нет'; continue }
        $v = [ShowCheck]::Look($shots[$k], $rgb, ($x / [int]$size[0]), ($y / [int]$size[1]), 0.75, 0.75)
        Say ($v[0] -gt 100 -and $v[1] -gt 100 -and $v[2] -gt 10 -and $v[3] -eq 0) "курсор, $k" `
            "клик $x,$y из $($size -join 'x'); страница $($v[0])x$($v[1]), точек курсора на месте $($v[2]), в стороне $($v[3])"
    }
    if ($win.Handle -ne [IntPtr]::Zero) {
        [ShowCheck]::Close($win.Handle); Start-Sleep -Milliseconds 1000
        $two = (Send-Cdp 'Runtime.evaluate' @{ expression = '1+1' }).result.value
        Say ($two -eq 2 -and [ShowCheck]::Find($p.Id) -eq [IntPtr]::Zero) 'закрытие окна cdp' "сессия отвечает: $two"
    }
} catch { Say $false 'cdp --show' "$_" } finally { if (-not $p.HasExited) { $p.Kill() } }
exit $failed
