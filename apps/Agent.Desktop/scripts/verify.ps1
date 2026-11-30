<#
.SYNOPSIS
    Agent.Desktop 一次完整验证：构建 → 无界面自检 → 控件事件探针。

.DESCRIPTION
    三层验证各司其职：
      * 构建：0 警告 0 错误；
      * 自检（--self-check）：业务状态逻辑断言，毫秒级，不连宿主；
      * 探针（--ui-probe）：在真实窗口里触发控件事件，验证「事件是否真的接到处理器」。
    三者任一失败即返回非 0。

    ！探针会启动真实窗口并连接本地宿主，需要工作区可访问。

.EXAMPLE
    pwsh -File apps/Agent.Desktop/scripts/verify.ps1
    pwsh -File apps/Agent.Desktop/scripts/verify.ps1 -NoBuild -Workspace D:\agent-lab\ui-v19\workspace
    # 顺带跑变异测试（慢，但能证明断言不是空转）
    pwsh -File apps/Agent.Desktop/scripts/verify.ps1 -Mutations
#>
param(
    [string]$DotnetRoot = 'D:\agent-lab\dotnet',
    [string]$Workspace = 'D:\agent-lab\ui-v19\workspace',
    [switch]$NoBuild,
    [switch]$SkipProbe,
    # 变异测试：证明断言真的会失败（约 5-8 分钟，默认不跑）。
    [switch]$Mutations
)

$ErrorActionPreference = 'Stop'
$repoRoot = Resolve-Path (Join-Path $PSScriptRoot '..\..\..')
$project = Join-Path $repoRoot 'apps\Agent.Desktop\Agent.Desktop.csproj'
$exe = Join-Path $repoRoot 'apps\Agent.Desktop\bin\Debug\net10.0\Agent.Desktop.exe'

if (Test-Path (Join-Path $DotnetRoot 'dotnet.exe')) { $env:DOTNET_ROOT = $DotnetRoot }
$env:DOTNET_CLI_TELEMETRY_OPTOUT = '1'
$env:DOTNET_NOLOGO = '1'
$dotnet = if (Test-Path (Join-Path $DotnetRoot 'dotnet.exe')) { Join-Path $DotnetRoot 'dotnet.exe' } else { 'dotnet' }

# 旧进程会锁住 bin 下的 exe。
Get-Process Agent.Desktop -ErrorAction SilentlyContinue | Stop-Process -Force

if (-not $NoBuild) {
    Write-Host '【0/3】主题键一致性…'
$themeCheck = Join-Path $PSScriptRoot 'check-theme-keys.ps1'
if (Test-Path $themeCheck) {
    & pwsh -NoProfile -File $themeCheck
    if ($LASTEXITCODE -ne 0) { Write-Host '验证失败：浅色主题缺少颜色键。' -ForegroundColor Red; exit 1 }
}

Write-Host '【0/3】占位词一致性…'
$vocabCheck = Join-Path $PSScriptRoot 'check-vocabulary.ps1'
if (Test-Path $vocabCheck) {
    & pwsh -NoProfile -File $vocabCheck
    if ($LASTEXITCODE -ne 0) { Write-Host '验证失败：占位词漂移（按约定改，勿引入第五种说法）。' -ForegroundColor Red; exit 1 }
}

Write-Host '【0/3】派生属性通知…'
$notifyCheck = Join-Path $PSScriptRoot 'check-vm-notifications.ps1'
if (Test-Path $notifyCheck) {
    & pwsh -NoProfile -File $notifyCheck
    if ($LASTEXITCODE -ne 0) { Write-Host '验证失败：有派生属性改了却没人通知（界面会停在旧值）。' -ForegroundColor Red; exit 1 }
}

Write-Host '【1/3】构建…'
    & $dotnet build $project -v q
    if ($LASTEXITCODE -ne 0) { Write-Host "构建失败（$LASTEXITCODE）" -ForegroundColor Red; exit $LASTEXITCODE }
}

Write-Host '【2/3】无界面自检…'
$selfCheckReport = Join-Path $env:TEMP 'agent-desktop-selfcheck.txt'
Remove-Item $selfCheckReport -ErrorAction SilentlyContinue
$self = Start-Process -FilePath $exe -ArgumentList '--self-check','--self-check-out',$selfCheckReport -PassThru
$deadline = (Get-Date).AddSeconds(120)
while (-not $self.HasExited -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 300 }
if (-not $self.HasExited) { $self.Kill(); Write-Host '自检超时' -ForegroundColor Red; exit 3 }
$selfCode = $self.ExitCode
if (Test-Path $selfCheckReport) {
    (Get-Content $selfCheckReport -Encoding UTF8) | Select-String '合计' | ForEach-Object { Write-Host $_.Line }
}

$probeResults = @()
if (-not $SkipProbe) {
    Write-Host '【3/3】控件事件探针…'

    # 探针需要抽屉停在对应页才有控件可点：用 --probe-tab 让应用自己切页，
    # 不写 ui.json，因此不会改动用户偏好。
    foreach ($action in @('toggle-change-group','cycle-inspector-width','toggle-log-filter','banner-ttl','code-copy','conversation-more','project-more','copy-last-key','toggle-tools-key','reading-width','transcript-keys','tab-order','search-nav','search-esc','undo-quote','inspector-tabs','settings-shortcut','compaction-panel')) {
        switch ($action) {
'toggle-change-group' { $tab = 0 }
'toggle-log-filter'   { $tab = 4 }
            default               { $tab = 0 }
        }
        $out = Join-Path $env:TEMP "agent-desktop-probe-$action.txt"
        Remove-Item $out -ErrorAction SilentlyContinue
        $line = "FAIL $action 无结果文件"
        $exitCode = 1
        # 探针偶发时序抖动：失败时重启应用重试一次（最多 2 次），只有两次都失败才记 FAIL。
        for ($attempt = 1; $attempt -le 2; $attempt++) {
            Remove-Item $out -ErrorAction SilentlyContinue
            if ($attempt -gt 1) { Get-Process Agent.Desktop,agent-host -ErrorAction SilentlyContinue | Stop-Process -Force; Start-Sleep -Milliseconds 800 }
            $proc = Start-Process -FilePath $exe -ArgumentList '--workspace',$Workspace,'--ui-probe',$action,'--probe-out',$out,'--probe-tab',$tab -PassThru
            $until = (Get-Date).AddSeconds(60)
            while (-not $proc.HasExited -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 300 }
            if (-not $proc.HasExited) { $proc.Kill(); $line = "FAIL $action 超时"; $exitCode = 1 }
            else {
                $exitCode = $proc.ExitCode
                $line = if (Test-Path $out) { (Get-Content $out -Encoding UTF8 | Select-Object -First 1) } else { "FAIL $action 无结果文件" }
            }
            if ($exitCode -ne 1) { break }
        }
        # 退出码 2 表示前置不满足（例如当前没有可折叠的分组），不算失败。
        if ($exitCode -eq 2) { $probeResults += "SKIP $action $line" } else { $probeResults += "$line" }
    }
    Get-Process Agent.Desktop,agent-host -ErrorAction SilentlyContinue | Stop-Process -Force

    $probeResults | ForEach-Object { Write-Host $_ }
}

$probeFailed = ($probeResults | Where-Object { $_ -match '^FAIL' }).Count
Write-Host ''
if ($selfCode -eq 0 -and $probeFailed -eq 0 -and $Mutations) {
    Write-Host '【附加】变异测试（证明断言真的会失败）…'
    & pwsh -NoProfile -File (Join-Path $PSScriptRoot 'mutation-check.ps1') -DotnetRoot $DotnetRoot
    if ($LASTEXITCODE -ne 0) {
        Write-Host '验证失败：存在断言退化（变异未让目标断言失败）。' -ForegroundColor Red
        exit 1
    }
}
if ($selfCode -eq 0 -and $probeFailed -eq 0) {
    Write-Host '验证通过：构建 + 自检 + 探针。' -ForegroundColor Green
    exit 0
}
Write-Host "验证失败：自检退出码 $selfCode，探针失败 $probeFailed 项。" -ForegroundColor Red
exit 1