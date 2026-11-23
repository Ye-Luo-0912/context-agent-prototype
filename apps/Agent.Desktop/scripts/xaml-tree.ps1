#!/usr/bin/env pwsh
<#
.SYNOPSIS
    输出 XAML 中某个元素/名称的完整嵌套路径（开闭标签行号 + 缩进）。

.DESCRIPTION
    改这段 XAML 时反复因为「数错标签归属」把文件改坏（973 行的 </ItemsControl>
    其实是审批卡内的嵌套列表，不是对话流）。这个脚本把嵌套关系算出来，不靠人工判断。

    做法：逐字符扫描，跳过注释、字符串、CDATA；维护元素栈；
    命中目标后打印从根到目标的路径，以及目标元素的完整子树边界。

.PARAMETER Path
    XAML 文件路径。

.PARAMETER Name
    目标控件名（x:Name="..."）或元素名（如 ScrollViewer）。二者都可，Name 优先。

.PARAMETER Children
    同时列出目标元素的所有直接子元素的 (行号, 元素名)。

.EXAMPLE
    pwsh -File scripts/xaml-tree.ps1 -Path apps/Agent.Desktop/MainWindow.axaml -Name TranscriptItems
#>
param(
    [Parameter(Mandatory = $true)][string]$Path,
    [Parameter(Mandatory = $true)][string]$Name,
    [switch]$Children
)

$ErrorActionPreference = 'Stop'
if (-not (Test-Path $Path)) { Write-Error "找不到文件：$Path"; exit 2 }

$text = Get-Content $Path -Raw
$lines = Get-Content $Path

# 扫描出所有标签：(Line, Kind=Open|Close|Self, ElementName, IsTarget)
$tags = New-Object System.Collections.Generic.List[object]
$line = 1
$i = 0
$n = $text.Length
while ($i -lt $n) {
    $ch = $text[$i]
    if ($ch -eq "`n") { $line++; $i++; continue }

    # 注释
    if ($ch -eq '<' -and $i + 3 -lt $n -and $text.Substring($i, 4) -eq '<!--') {
        $end = $text.IndexOf('-->', $i + 4)
        if ($end -lt 0) { break }
        $line += ($text.Substring($i, $end - $i)).Split("`n").Count - 1
        $i = $end + 3
        continue
    }
    # CDATA
    if ($ch -eq '<' -and $i + 8 -lt $n -and $text.Substring($i, 9) -eq '<![CDATA[') {
        $end = $text.IndexOf(']]>', $i + 9)
        if ($end -lt 0) { break }
        $line += ($text.Substring($i, $end - $i)).Split("`n").Count - 1
        $i = $end + 3
        continue
    }

    if ($ch -ne '<') { $i++; continue }

    # 读取标签名
    $j = $i + 1
    $isClose = $false
    if ($j -lt $n -and $text[$j] -eq '/') { $isClose = $true; $j++ }
    $nameStart = $j
    while ($j -lt $n -and ($text[$j] -match '[A-Za-z0-9_.:-]')) { $j++ }
    $elementName = $text.Substring($nameStart, $j - $nameStart)

    # 找到标签结束（跳过引号内的 >）
    $k = $j
    $inQuote = $false
    $quoteChar = [char]0
    while ($k -lt $n) {
        $c = $text[$k]
        if ($inQuote) {
            if ($c -eq $quoteChar) { $inQuote = $false }
        }
        elseif ($c -eq '"' -or $c -eq "'") { $inQuote = $true; $quoteChar = $c }
        elseif ($c -eq '>') { break }
        $k++
    }
    if ($k -ge $n) { break }

    $body = $text.Substring($i, $k - $i + 1)

    # 元素值属性（用于匹配 x:Name）；属性值里的换行不影响行号统计
    $attrEnd = if ($isClose) { 0 } else { $body.Length - 1 }
    $isSelfClosing = $false
    if (-not $isClose) {
        $trimmed = $body.TrimEnd()
        $isSelfClosing = $trimmed.EndsWith('/>')
    }

    if ($elementName.Length -gt 0) {
        $tags.Add([pscustomobject]@{
            Line    = $line
            Kind    = if ($isClose) { 'Close' } elseif ($isSelfClosing) { 'Self' } else { 'Open' }
            Element = $elementName
            Body    = $body
        })
    }

    $line += ($body).Split("`n").Count - 1
    $i = $k + 1
}

# 用栈配对，建立每个元素的父子关系
$stack = New-Object System.Collections.Generic.Stack[object]
$nodes = New-Object System.Collections.Generic.List[object]

foreach ($tag in $tags) {
    if ($tag.Kind -eq 'Open') {
        $node = [pscustomobject]@{
            Element = $tag.Element
            Open    = $tag.Line
            Close   = -1
            Depth   = $stack.Count
            Parent  = if ($stack.Count -gt 0) { $stack.Peek() } else { $null }
            Body    = $tag.Body
        }
        $nodes.Add($node)
        $stack.Push($node)
    }
    elseif ($tag.Kind -eq 'Self') {
        $node = [pscustomobject]@{
            Element = $tag.Element
            Open    = $tag.Line
            Close   = $tag.Line
            Depth   = $stack.Count
            Parent  = if ($stack.Count -gt 0) { $stack.Peek() } else { $null }
            Body    = $tag.Body
        }
        $nodes.Add($node)
    }
    else {
        if ($stack.Count -eq 0) {
            Write-Warning "第 $($tag.Line) 行出现多余的 </$($tag.Element)>"
            continue
        }
        $top = $stack.Pop()
        if ($top.Element -ne $tag.Element) {
            Write-Warning "第 $($tag.Line) 行 </$($tag.Element)> 与第 $($top.Open) 行 <$($top.Element)> 不匹配"
        }
        $top.Close = $tag.Line
    }
}

if ($stack.Count -gt 0) {
    foreach ($left in $stack) { Write-Warning "第 $($left.Open) 行 <$($left.Element)> 从未闭合" }
}

# 查找目标：先按 x:Name，再按元素名
$targets = @($nodes | Where-Object { $_.Body -match ('x:Name\s*=\s*"' + [regex]::Escape($Name) + '"') })
if ($targets.Count -eq 0) { $targets = @($nodes | Where-Object { $_.Element -eq $Name }) }

if ($targets.Count -eq 0) {
    Write-Host "未找到 '$Name'。" -ForegroundColor Yellow
    Write-Host "文件里出现过的元素名（去重）："
    $nodes | Select-Object -ExpandProperty Element | Sort-Object -Unique | ForEach-Object { "  $_" }
    exit 3
}

foreach ($target in $targets) {
    Write-Host ""
    Write-Host "=== $($target.Element)  第 $($target.Open)..$($target.Close) 行 ===" -ForegroundColor Cyan

    # 祖先路径
    $chain = @()
    $p = $target.Parent
    while ($null -ne $p) { $chain = @($p) + $chain; $p = $p.Parent }
    Write-Host "祖先路径（根 → 父）："
    foreach ($a in $chain) {
        Write-Host ("  {0,5}  {1}{2}" -f $a.Open, ('  ' * $a.Depth), $a.Element)
    }
    Write-Host ("  {0,5}  {1}{2}   ← 目标（开 {0} / 闭 {3}）" -f $target.Open, ('  ' * $target.Depth), $target.Element, $target.Close) -ForegroundColor Green

    if ($Children) {
        Write-Host "直接子元素："
        $kids = @($nodes | Where-Object { $_.Parent -eq $target })
        if ($kids.Count -eq 0) { Write-Host "  （无）" }
        foreach ($kid in $kids) {
            Write-Host ("  {0,5}..{1,-5} {2}" -f $kid.Open, $kid.Close, $kid.Element)
        }
    }
}

exit 0
