# ADR 083: настройки Windows, которых страница не сообщает, но от которых зависит то, что она
# видит: сглаживание и параметры DirectWrite, колесо, автоповтор клавиш, режим основного дисплея,
# шрифты, поставленные пользователем. Только чтение (SPI_GET*, реестр), без ввода и без окон.
# Аргумент — временный каталог сборщика: Add-Type кладёт туда промежуточные файлы.
param([Parameter(Mandatory)][string]$Tmp)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding $false
$env:TMP = $Tmp
$env:TEMP = $Tmp
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class UntraOs {
    [DllImport("user32.dll", SetLastError = true)]
    static extern bool SystemParametersInfoW(uint action, uint param, out uint value, uint winini);
    [DllImport("user32.dll")] public static extern int GetSystemMetrics(int index);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    static extern bool EnumDisplaySettingsW(string device, int mode, byte[] devmode);
    [DllImport("dwrite.dll")]
    static extern int DWriteCreateFactory(int type, ref Guid iid, out IntPtr factory);
    [UnmanagedFunctionPointer(CallingConvention.StdCall)] delegate int CreateParams(IntPtr self, out IntPtr p);
    [UnmanagedFunctionPointer(CallingConvention.StdCall)] delegate float GetFloat(IntPtr self);
    [UnmanagedFunctionPointer(CallingConvention.StdCall)] delegate int GetInt(IntPtr self);

    public static uint Spi(uint action) {
        uint v;
        if (!SystemParametersInfoW(action, 0, out v, 0))
            throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
        return v;
    }
    static Delegate Slot(IntPtr obj, int i, Type t) {
        IntPtr f = Marshal.ReadIntPtr(Marshal.ReadIntPtr(obj), i * IntPtr.Size);
        return Marshal.GetDelegateForFunctionPointer(f, t);
    }
    // ширина, высота, бит на точку, Гц: DEVMODEW основного дисплея (ENUM_CURRENT_SETTINGS = -1)
    public static uint[] Display() {
        byte[] m = new byte[220];
        BitConverter.GetBytes((ushort)220).CopyTo(m, 68);
        if (!EnumDisplaySettingsW(null, -1, m)) throw new Exception("EnumDisplaySettings");
        return new uint[] { BitConverter.ToUInt32(m, 172), BitConverter.ToUInt32(m, 176),
            BitConverter.ToUInt32(m, 168), BitConverter.ToUInt32(m, 184) };
    }
    // IDWriteFactory::CreateRenderingParams (слот 10), IDWriteRenderingParams (слоты 3..7):
    // gamma, enhancedContrast, clearTypeLevel, pixelGeometry, renderingMode основного монитора
    public static object[] DirectWrite() {
        Guid iid = new Guid("b859ee5a-d838-4b5b-a2e8-1adc7d93db48");
        IntPtr f, p;
        Marshal.ThrowExceptionForHR(DWriteCreateFactory(0, ref iid, out f));
        Marshal.ThrowExceptionForHR(((CreateParams)Slot(f, 10, typeof(CreateParams)))(f, out p));
        object[] r = {
            ((GetFloat)Slot(p, 3, typeof(GetFloat)))(p), ((GetFloat)Slot(p, 4, typeof(GetFloat)))(p),
            ((GetFloat)Slot(p, 5, typeof(GetFloat)))(p), ((GetInt)Slot(p, 6, typeof(GetInt)))(p),
            ((GetInt)Slot(p, 7, typeof(GetInt)))(p) };
        Marshal.Release(p);
        Marshal.Release(f);
        return r;
    }
}
'@
$dw = [UntraOs]::DirectWrite()
$dm = [UntraOs]::Display()
# имена шрифтов из раздела текущего пользователя; путей к файлам нет
$key = Get-Item 'HKCU:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts' -ErrorAction SilentlyContinue
$user = @(if ($key) { $key.GetValueNames() | Where-Object { $_ } | Sort-Object })
[ordered]@{
    fontSmoothing = [UntraOs]::Spi(0x004A) -ne 0
    fontSmoothingType = [UntraOs]::Spi(0x200A)
    fontSmoothingContrast = [UntraOs]::Spi(0x200C)
    fontSmoothingOrientation = [UntraOs]::Spi(0x2012)
    directWrite = [ordered]@{
        gamma = $dw[0]; enhancedContrast = $dw[1]; clearTypeLevel = $dw[2]
        pixelGeometry = $dw[3]; renderingMode = $dw[4]
    }
    keyboardDelay = [UntraOs]::Spi(0x0016)
    keyboardSpeed = [UntraOs]::Spi(0x000A)
    wheelScrollLines = [UntraOs]::Spi(0x0068)
    wheelScrollChars = [UntraOs]::Spi(0x006C)
    monitors = [UntraOs]::GetSystemMetrics(80)
    primaryDisplay = [ordered]@{ width = $dm[0]; height = $dm[1]; bitsPerPixel = $dm[2]; frequencyHz = $dm[3] }
    userFonts = $user
} | ConvertTo-Json -Compress -Depth 4
