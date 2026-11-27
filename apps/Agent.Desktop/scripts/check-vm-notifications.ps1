# 组合属性通知检查：找出"由其它状态派生、但没人 Raise"的属性。
#
# 背景：这个项目已经踩过三次同类 bug——属性值算得对，但集合/字段变化时没人通知，
# 界面就一直显示旧值：
#   · StatusSummary（工作区绑定后仍显示「未绑定工作区」）
#   · ShowEmptyState（矮窗口下空态没收回）
#   · HasLastConversation（空态「继续上次」不出现）
#
# 规则（启发式）：找表达式体属性 `public T Name => ...`，其表达式引用了字段/集合，
# 且整个 ViewModels 目录里找不到 `Raise(nameof(Name))`。
#
# 基线白名单：已知"不可变的派生属性"（由 init 属性或构造后重建的对象派生），
# 列在下面。命中白名单的静默通过；**出现白名单外的新条目就失败**——
# 这样它才是闸门，而不只是提示。
#
# 用法：
#   pwsh -File scripts/check-vm-notifications.ps1            # 闸门模式（默认）
#   pwsh -File scripts/check-vm-notifications.ps1 -List      # 只列出全部待复查
param(
    [string]$Path = 'apps/Agent.Desktop/ViewModels',
    [switch]$List
)
$ErrorActionPreference = 'Stop'
if (-not (Test-Path $Path)) { throw "找不到目录：$Path" }

# 已知误报：不可变派生。三类：
#   A. 行对象（Rows/TranscriptRow）构造时设定，之后整体重建而非原地改；
#   B. 记录/值对象（ComposerAttachments）只读属性；
#   C. 常量式派生（版本号）。
# 新增条目必须写清属于哪一类，否则闸门会一直红着。
$baseline = @(
    'ComposerAttachments.cs|OutsideText'
    'MainWindowViewModel.Connection.cs|CurrentTransportLabel'
    'MainWindowViewModel.cs|AppVersion'
    'MainWindowViewModel.Transcript.cs|ViewStart'
    'Rows.cs|CountText'
    'Rows.cs|DeltaText'
    'Rows.cs|HasDelta'
    'Rows.cs|HasOldArtifact'
    'Rows.cs|HasPath'
    'Rows.cs|HasProjectLabel'
    'Rows.cs|IsDenied'
    'Rows.cs|NumberText'
    'Rows.cs|RequestIdShort'
    'Rows.cs|Subtitle'
    'TranscriptRow.cs|Children'
    'TranscriptRow.cs|CountText'
    'TranscriptRow.cs|DiffLines'
    'TranscriptRow.cs|HasCommandLine'
    'TranscriptRow.cs|HasDuration'
    'TranscriptRow.cs|PreviewSource'
)

$files = Get-ChildItem $Path -Filter '*.cs' -File
$text = ($files | ForEach-Object { Get-Content $_.FullName -Raw }) -join "`n"
$propRx = [regex]'(?m)^\s*public\s+(?:static\s+)?(?:readonly\s+)?[\w\.<>,\[\]\?\s]+?\s+(\w+)\s*=>\s*(.+?);\s*$'

$suspects = @()
foreach ($file in $files) {
    $content = Get-Content $file.FullName -Raw
    foreach ($match in $propRx.Matches($content)) {
        $name = $match.Groups[1].Value
        $expr = $match.Groups[2].Value
        $referencesState = $expr -match '_\w+' `
            -or $expr -match '\.(Count|Length)\b' `
            -or $expr -match '\b[A-Z]\w+\.(Any|All|First|Last|Select|Contains)' `
            -or $expr -match '\b[A-Z]\w+\s*(?:>|<|==|!=|\?|&&|\|\|)'
        if (-not $referencesState) { continue }
        if ($text.Contains("Raise(nameof($name))")) { continue }
        $suspects += [pscustomobject]@{ 文件 = $file.Name; 属性 = $name; 表达式 = ($expr -replace '\s+', ' ').Trim() }
    }
}

if ($List) {
    if ($suspects.Count -eq 0) { Write-Host '未发现派生未通知属性。' -ForegroundColor Green; exit 0 }
    $suspects | Sort-Object 文件, 属性 | Format-Table -AutoSize | Out-String -Width 200 | Write-Host
    Write-Host ("共 {0} 条待复查。" -f $suspects.Count) -ForegroundColor Yellow
    exit 0
}

$new = @($suspects | Where-Object { $baseline -notcontains ("{0}|{1}" -f $_.文件, $_.属性) })
if ($new.Count -eq 0) {
    Write-Host ("PASS 派生属性通知齐全（基线 {0} 条已知误报）" -f $baseline.Count) -ForegroundColor Green
    exit 0
}

Write-Host ("FAIL 新增 {0} 条「派生但没通知」的属性：" -f $new.Count) -ForegroundColor Red
$new | Sort-Object 文件, 属性 | Format-Table -AutoSize | Out-String -Width 200 | Write-Host
Write-Host '     —— 若确实不可变（init 属性/整体重建），把它加进本脚本的 $baseline 并说明原因。' -ForegroundColor Yellow
exit 1
