# 屏幕区域截图：用于核对**弹出层**（Flyout / MenuFlyout / ToolTip / 浮层）。
#
# 为什么需要它：ui-capture 里常用的 PrintWindow(hwnd) 只抓窗口自己的表面，
# 弹出层是独立顶层窗口，永远拍不到——之前核对底栏诊断浮层时就吃了这个亏，
# 误以为「浮层被 light-dismiss 关掉了」。
#
# 用法：
#   pwsh -File capture-screen.ps1 -Out D:\shot.png [-ProcessName Agent.Desktop]
#
# 注意：要求目标窗口在屏幕上可见且未被遮挡（不做任何激活，避免触发 light-dismiss）。
param(
    [Parameter(Mandatory = $true)][string]$Out,
    [string]$ProcessName = 'Agent.Desktop',
    [int]$Padding = 0
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
Add-Type @'
using System;
using System.Runtime.InteropServices;
public class ScreenCap {
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
}
'@

$process = Get-Process -Name $ProcessName -ErrorAction SilentlyContinue |
    Where-Object { $_.MainWindowHandle -ne 0 } |
    Select-Object -First 1
if ($null -eq $process) { throw "$ProcessName 没有可见主窗口" }

$handle = $process.MainWindowHandle
if (-not [ScreenCap]::IsWindowVisible($handle)) { throw "$ProcessName 主窗口不可见" }

$rect = New-Object ScreenCap+RECT
[ScreenCap]::GetWindowRect($handle, [ref]$rect) | Out-Null
$x = $rect.Left - $Padding
$y = $rect.Top - $Padding
$width = ($rect.Right - $rect.Left) + 2 * $Padding
$height = ($rect.Bottom - $rect.Top) + 2 * $Padding
if ($width -le 0 -or $height -le 0) { throw "窗口尺寸异常：${width}x${height}" }

$bitmap = New-Object System.Drawing.Bitmap($width, $height)
$graphics = [System.Drawing.Graphics]::FromImage($bitmap)
$graphics.CopyFromScreen($x, $y, 0, 0, (New-Object System.Drawing.Size($width, $height)))
$graphics.Dispose()
$bitmap.Save($Out, [System.Drawing.Imaging.ImageFormat]::Png)
$bitmap.Dispose()

Write-Host ("已截屏幕区域 {0}x{1} @ ({2},{3}) -> {4}" -f $width, $height, $x, $y, $Out)
