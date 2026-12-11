# 变异测试：证明自检断言**真的会失败**。
#
# 动机：断言全绿只证明"没有失败"，不证明"失败会被发现"。
# 第 39～41 轮用人工变异抓到过两条假覆盖（一条自证、一条场景未驱动），
# 这里把那批已验证有效的变异固化成清单，让"断言退化"能被一键发现。
#
# 每条变异：改产品代码 → 期望指定断言失败 → 自动还原（逐字节核对）。
# 若某条变异**没有**让目标断言失败，说明该断言已退化（或产品逻辑被改得不再可达）。
#
# 用法：
#   pwsh -File apps/Agent.Desktop/scripts/mutation-check.ps1
#   pwsh -File apps/Agent.Desktop/scripts/mutation-check.ps1 -DryRun       # 只列出清单
#   pwsh -File apps/Agent.Desktop/scripts/mutation-check.ps1 -Only 审批短号  # 只跑部分
#
# 注意：只改 `exe 引用的产品源码`，跑完必定还原；不碰 git 状态，不动他人未提交改动。
param(
    [string]$DotnetRoot = 'D:\agent-lab\dotnet',
    [switch]$DryRun,
    [string[]]$Only
)

$ErrorActionPreference = 'Stop'
$repoRoot = Resolve-Path (Join-Path $PSScriptRoot '..\..\..')
$project = Join-Path $repoRoot 'apps\Agent.Desktop\Agent.Desktop.csproj'
$selfCheckScript = Join-Path $PSScriptRoot 'self-check.ps1'
$reportPath = Join-Path $env:TEMP 'agent-desktop-selfcheck.txt'

$dotnet = if (Test-Path (Join-Path $DotnetRoot 'dotnet.exe')) { Join-Path $DotnetRoot 'dotnet.exe' } else { 'dotnet' }
if (Test-Path (Join-Path $DotnetRoot 'dotnet.exe')) { $env:DOTNET_ROOT = $DotnetRoot }
$env:DOTNET_CLI_TELEMETRY_OPTOUT = '1'
$env:DOTNET_NOLOGO = '1'

$mutations = @(
    [pscustomobject]@{
        名称 = '用户行投递状态'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.Transcript.cs'
        原文 = "var row = new UserMessageRow { Text = text, DeliveryText = initialDelivery };"
        改成 = "var row = new UserMessageRow { Text = text, DeliveryText = string.Empty };"
        期望失败 = '用户行-创建即带投递状态'
    }
    [pscustomobject]@{
        名称 = '审批短号'
        文件 = 'apps/Agent.Desktop/ViewModels/Rows.cs'
        原文 = 'public string RequestIdShort => RequestId.Length > 8 ? RequestId[..8] : RequestId;'
        改成 = 'public string RequestIdShort => RequestId;'
        期望失败 = '审批请求号-短号够短'
    }
    [pscustomobject]@{
        名称 = '浮层无图不开'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.cs'
        原文 = "        if (row.PreviewBitmap is null)`n        {`n            return;`n        }`n        LightboxImage = row.PreviewBitmap;"
        改成 = "        LightboxImage = row.PreviewBitmap;"
        期望失败 = '浮层-无图不开'
    }
    [pscustomobject]@{
        名称 = '改动卡不编造'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.Drawer.cs'
        原文 = "        if (items.Count == 0)`n        {`n            return;`n        }"
        改成 = "        if (items.Count == 0)`n        {`n            items = [];`n        }"
        期望失败 = '宿主未报告改动则不造卡'
    }
    [pscustomobject]@{
        名称 = '取消态文案'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.cs'
        原文 = 'private string _cancelStateText = "尚未发出取消请求。";'
        改成 = 'private string _cancelStateText = "已确认取消。";'
        期望失败 = '取消态-初始文案'
    }
    [pscustomobject]@{
        名称 = '回合结束态'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.Transcript.cs'
        原文 = "        AddTranscriptRow(new TurnSummaryRow`n        {`n            DurationText = duration,"
        改成 = "        if (DateTime.Now.Year < 2000) AddTranscriptRow(new TurnSummaryRow`n        {`n            DurationText = duration,"
        期望失败 = '回合结束-一定留下结束态'
    }
    [pscustomobject]@{
        名称 = '工件游标'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.Drawer.cs'
        原文 = '        ? $"还有后续 · 下一页从字节 {next} 开始"'
        改成 = '        ? "还有后续"'
        期望失败 = '工件续页-有游标'
    }
    [pscustomobject]@{
        名称 = '生命周期不建行'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.Drawer.cs'
        原文 = '                TryEventString(envelope.Event, "lifecycle", out var lifecycle);'
        改成 = "                TryEventString(envelope.Event, `"lifecycle`", out var lifecycle);`n                AppendUserRow(`"（变异）生命周期也建行`", `"已受理`");"
        期望失败 = '生命周期事件不自行建行'
    }
    [pscustomobject]@{
        名称 = '节点会话通知'
        文件 = 'apps/Agent.Desktop/ViewModels/Rows.cs'
        原文 = "            Raise(nameof(HasConversations));`n            Raise(nameof(IsEmpty));"
        改成 = ""
        期望失败 = '节点会话-增删要通知可见性'
    }
    [pscustomobject]@{
        名称 = '继续上次入口'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.Transcript.cs'
        原文 = '            var goal = last.Goal.Length > 24 ? last.Goal[..24] + "…" : last.Goal;'
        改成 = '            var goal = string.Empty;'
        期望失败 = '空态-继续上次入口'
    }
    [pscustomobject]@{
        名称 = '上下文用量'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.cs'
        原文 = '            _hasRoundUsage = true;'
        改成 = '            _hasRoundUsage = false;'
        期望失败 = '上下文用量-如实显示最近一轮'
    }
    [pscustomobject]@{
        名称 = '复制最近回复'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.Transcript.cs'
        原文 = '        .OfType<AssistantMessageRow>()' + "`n" + '        .LastOrDefault()?.Text ?? string.Empty;'
        改成 = '        .OfType<AssistantMessageRow>()' + "`n" + '        .FirstOrDefault()?.Text ?? string.Empty;'
        期望失败 = '键盘-复制最近一条助手回复'
    }
    [pscustomobject]@{
        名称 = '徽章通知'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.Drawer.cs'
        原文 = "                Raise(nameof(PendingBadgeText));`n"
        改成 = ""
        期望失败 = '徽章派生属性要通知'
    }
    [pscustomobject]@{
        名称 = '审计筛选'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.Drawer.cs'
        原文 = '        var rows = _auditOnlyDenied'
        改成 = '        var rows = false'
        期望失败 = '权限审计-只看拒绝'
    }
    [pscustomobject]@{
        名称 = '抽屉空态原因'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.Drawer.cs'
        原文 = '    internal string DrawerUnavailableHint(string subject) => !IsConnected'
        改成 = '    internal string DrawerUnavailableHint(string subject) => false'
        期望失败 = '抽屉空态按原因区分'
    }
    [pscustomobject]@{
        名称 = '首屏引导'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.Transcript.cs'
        原文 = '    public string EmptyStateLead => HasWorkspace'
        改成 = '    public string EmptyStateLead => true'
        期望失败 = '首屏引导随工作区状态变化'
    }
    [pscustomobject]@{
        名称 = '工具行状态词'
        文件 = 'apps/Agent.Desktop/ViewModels/TranscriptRow.cs'
        原文 = '        && !string.Equals(_state, ActionText, StringComparison.Ordinal);'
        改成 = '        && true;'
        期望失败 = '工具行-不重复状态词'
    }
    [pscustomobject]@{
        名称 = '选中行复制文本'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.Transcript.cs'
        原文 = '        UserMessageRow user => user.Text,'
        改成 = '        UserMessageRow user => string.Empty,'
        期望失败 = '选中行-可复制文本'
    }
    [pscustomobject]@{
        名称 = '引用到草稿'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.Composer.cs'
        原文 = '        GoalInput = quoted + GoalInput;'
        改成 = '        GoalInput = GoalInput;'
        期望失败 = '引用到草稿-纯文本与段落'
    }
    [pscustomobject]@{
        名称 = '复制走纯文本'
        文件 = 'apps/Agent.Desktop/ViewModels/TranscriptRow.cs'
        原文 = '    public string CopyText => MarkdownPlainText.Convert(_text);'
        改成 = '    public string CopyText => _text;'
        期望失败 = '复制与引用共用纯文本'
    }
    [pscustomobject]@{
        名称 = '撤销引用'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.Composer.cs'
        原文 = '        GoalInput = _quoteUndoDraft;'
        改成 = '        GoalInput = GoalInput;'
        期望失败 = '引用可撤销且不覆盖编辑'
    }
    [pscustomobject]@{
        名称 = '抽屉行笔刷'
        文件 = 'apps/Agent.Desktop/ViewModels/Rows.cs'
        原文 = '        => PropertyChanged?.Invoke(this, new System.ComponentModel.PropertyChangedEventArgs(nameof(DeltaBrush)));'
        改成 = '        => PropertyChanged?.Invoke(this, new System.ComponentModel.PropertyChangedEventArgs(nameof(Path)));'
        期望失败 = '抽屉行-笔刷可刷新'
    }
    [pscustomobject]@{
        名称 = '顶栏状态芯片'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.cs'
        原文 = '        : HasPendingApprovals ? $"待审批 {PendingApprovalCount}" : RunStateBadge;'
        改成 = '        : RunStateBadge;'
        期望失败 = '顶栏-面包屑与状态芯片'
    }
    [pscustomobject]@{
        名称 = '已应用勾号'
        文件 = 'apps/Agent.Desktop/ViewModels/TranscriptRow.cs'
        原文 = '        public string DeliveryGlyph => _deliveryText is "已应用" or "已入账" ? "✓" : string.Empty;'
        改成 = '        public string DeliveryGlyph => _deliveryText.Length > 0 ? "✓" : string.Empty;'
        期望失败 = '消息卡-已应用标记'
    }
    [pscustomobject]@{
        名称 = '审批卡问句'
        文件 = 'apps/Agent.Desktop/ViewModels/Rows.cs'
        原文 = '            => "允许修改文件？",'
        改成 = '            => "允许写入？",'
        期望失败 = '审批卡-按类别问句标题'
    }
    [pscustomobject]@{
        名称 = '设置页开关'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.Drawer.cs'
        原文 = '        set => Set(ref _isSettingsPageOpen, value);'
        改成 = '            set => Set(ref _isSettingsPageOpen, false);'
        期望失败 = '设置独立页-开关'
    }
    [pscustomobject]@{
        名称 = '缓存命中率'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.cs'
        原文 = '            : $"{_lastRoundCachedTokens * 100.0 / _lastRoundInputTokens:0.#}%";'
        改成 = '            : $"{_costObservedCached * 100.0 / _costObservedInput:0.#}%";'
        期望失败 = '缓存命中率-每轮与累计'
    }
    [pscustomobject]@{
        名称 = '回合耗时单位'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.cs'
        原文 = '                var total = (end - start).TotalSeconds;'
        改成 = '                var total = (end - start).TotalMinutes;'
        期望失败 = '回合耗时-首字与总计'
    }
    [pscustomobject]@{
        名称 = '上下文阈值'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.cs'
        原文 = '    public bool IsContextNearLimit => ContextWindowPercent is >= 80;'
        改成 = '    public bool IsContextNearLimit => ContextWindowPercent is >= 99;'
        期望失败 = '上下文阈值-接近上限提示'
    }
    [pscustomobject]@{
        名称 = '吞吐分母'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.cs'
        原文 = '            var span = (end - first).TotalSeconds;'
        改成 = '            var span = (end - _turnSubmittedAt!.Value).TotalSeconds;'
        期望失败 = '吞吐-有效输出速率'
    }
    [pscustomobject]@{
        名称 = '维护预算文案'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.cs'
        原文 = '        parts.Add(maxTokens is { } tokens ? $"令牌上限 {tokens}" : "令牌上限：不限（宿主明确表示无上限）");'
        改成 = '        parts.Add(maxTokens is { } tokens ? $"令牌上限 {tokens}" : "令牌上限：未知");'
        期望失败 = '维护预算与压缩可见性'
    }
    [pscustomobject]@{
        名称 = '缓存趋势上限'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.cs'
        原文 = '                while (_cacheHitHistory.Count > CacheHistoryLength)'
        改成 = '                while (_cacheHitHistory.Count > 3)'
        期望失败 = '缓存趋势-最近8轮'
    }
    [pscustomobject]@{
        名称 = '压缩次数文案'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.cs'
        原文 = '        : $"压缩记录：累计 {_costCompactions} 次（本轮 {_roundCompactions} 次）" +'
        改成 = '        : $"压缩记录：累计 0 次（本轮 {_roundCompactions} 次）" +'
        期望失败 = '压缩记录-次数与折算'
    }
    [pscustomobject]@{
        名称 = '压缩合计含未知'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.cs'
        原文 = '                if (row.IsUnknown)
                {
                    unknown++;
                    continue;
                }'
        改成 = '                if (row.IsUnknown)
                {
                    unknown++;
                }'
        期望失败 = '压缩列表-身份与合计'
    }
    [pscustomobject]@{
        名称 = '车道代理判断'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.cs'
        原文 = '        _maintenanceLaneProxyOn = timeoutSecs is not null;'
        改成 = '        _maintenanceLaneProxyOn = true;'
        期望失败 = '维护车道-代理判断'
    }
    [pscustomobject]@{
        名称 = '折叠阈值'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.cs'
        原文 = '    private const int CompactionCollapsedCount = 3;'
        改成 = '    private const int CompactionCollapsedCount = 5;'
        期望失败 = '压缩折叠与空态'
    }
    [pscustomobject]@{
        名称 = '恢复结果如实性'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.Connection.cs'
        原文 = '              + $"有 {degradedEvidence} 项上级证据不可读，部分历史可能缺失。"'
        改成 = '              + $"有 {degradedEvidence} 项证据不可读。"'
        期望失败 = '恢复入口-结果如实展示'
    }
    [pscustomobject]@{
        名称 = '协议缓存命中率'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.cs'
        原文 = '            ProtocolCacheText = $"协议体缓存：本次没有可缓存帧（miss {miss} · 失效 {invalidated}），命中率不适用。";'
        改成 = '            ProtocolCacheText = $"协议体缓存：命中 0%（miss {miss}）。";'
        期望失败 = '重试与协议体缓存'
    }
    [pscustomobject]@{
        名称 = '验收页谎报'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.cs'
        原文 = '        + "契约字段齐全（验收项编号 / 覆盖域 / 验证修订），收到后本页直接展示。";'
        改成 = '        + "契约没有验收项字段。";'
        期望失败 = '验收页-回执与验证通行'
    }
    [pscustomobject]@{
        名称 = '拒绝也说成功'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.cs'
        原文 = '            : $"任务进度被拒绝：{taskId}（{reason}）";'
        改成 = '            : $"任务进度已更新：{taskId}（{reason}）";'
        期望失败 = '任务进度与回收-如实转述'
    }
    [pscustomobject]@{
        名称 = 'IO错误当已删'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.cs'
        原文 = '            ? head + $" · IO 错误 {ioErrors}（这些条目被保留，不是已删除）"'
        改成 = '            ? head'
        期望失败 = '任务进度与回收-如实转述'
    }
    [pscustomobject]@{
        名称 = '恢复忽略指定工件'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.Connection.cs'
        原文 = '        return trimmed.Length == 0 ? null : trimmed;'
        改成 = '        return null;'
        期望失败 = '恢复选择器-留空与指定'
    }
    [pscustomobject]@{
        名称 = '负事实说成空结果'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.cs'
        原文 = '        $"负事实：{toolName} 对 {target} 失败（{failure}）——这是已记录的失败事实，不是空结果";'
        改成 = '        $"负事实：{toolName} 对 {target} 没有结果（{failure}）";'
        期望失败 = '执行面-批次与负事实'
    }
    [pscustomobject]@{
        名称 = '窄窗口让位'
        文件 = 'apps/Agent.Desktop/ViewModels/MainWindowViewModel.Drawer.cs'
        原文 = 'internal const double MinTranscriptWidth = 420;'
        改成 = 'internal const double MinTranscriptWidth = 0;'
        期望失败 = '窄窗口-只自动让出抽屉'
    }
)

if ($Only) {
    $mutations = $mutations | Where-Object { $name = $_.名称; $Only | Where-Object { $name -like "*$_*" } }
    if (-not $mutations) { Write-Host '没有匹配的变异（检查 -Only 关键字）。' -ForegroundColor Yellow; exit 2 }
}

if ($DryRun) {
    Write-Host ("变异清单（{0} 条）：" -f $mutations.Count)
    $mutations | ForEach-Object { Write-Host ("  · {0,-14} {1,-24} → 期望失败：{2}" -f $_.名称, (Split-Path $_.文件 -Leaf), $_.期望失败) }
    exit 0
}

function Invoke-Build {
    & $dotnet build $project -v q 2>&1 | Out-Null
    return $LASTEXITCODE
}

function Get-FailNames {
    if (-not (Test-Path $reportPath)) { return @() }
    return @(Get-Content $reportPath -Encoding UTF8 | Where-Object { $_ -match '^FAIL\s+' } | ForEach-Object {
        ($_ -replace '^FAIL\s+', '') -replace '\s*·.*$', ''
    })
}

Write-Host '先跑一次基线自检（应全绿）…'
Get-Process Agent.Desktop -ErrorAction SilentlyContinue | Stop-Process -Force
if ((Invoke-Build) -ne 0) { Write-Host '基线构建失败。' -ForegroundColor Red; exit 1 }
& pwsh -NoProfile -File $selfCheckScript -NoBuild 2>&1 | Out-Null
if ($LASTEXITCODE -ne 0) { Write-Host '基线自检未通过，先修好再来做变异。' -ForegroundColor Red; exit 1 }
Write-Host '基线全绿。' -ForegroundColor Green

$rows = @()
$regressions = 0

foreach ($m in $mutations) {
    $path = Join-Path $repoRoot $m.文件
    if (-not (Test-Path $path)) { $rows += "x $($m.名称) | 文件缺失"; $regressions++; continue }

    $original = Get-Content $path -Raw
    $normalized = $original -replace "`r`n", "`n"
    $from = $m.原文 -replace "`r`n", "`n"
    $to = $m.改成 -replace "`r`n", "`n"

    if (-not $normalized.Contains($from)) {
        $rows += "x $($m.名称) | 锚点不存在（产品代码可能已改动）"
        $regressions++
        continue
    }

    Write-Host ("正在变异：{0} …" -f $m.名称)
    try {
        Set-Content $path $normalized.Replace($from, $to) -Encoding utf8 -NoNewline
        if ((Invoke-Build) -ne 0) { $rows += "x $($m.名称) | 变异后编译失败"; $regressions++; continue }
        & pwsh -NoProfile -File $selfCheckScript -NoBuild 2>&1 | Out-Null
        $fails = Get-FailNames
        if ($fails -contains $m.期望失败) {
            $rows += "PASS $($m.名称) | 断言如约失败：$($m.期望失败)"
        } else {
            $hit = ($fails | Measure-Object).Count
            $rows += "FAIL $($m.名称) | 期望「$($m.期望失败)」失败，实际失败 $hit 条"
            $regressions++
        }
    }
    finally {
        Set-Content $path $original -Encoding utf8 -NoNewline
        $restored = Get-Content $path -Raw
        if ($restored -ne $original) { Write-Host ("还原失败：{0}，请手工检查！" -f $path) -ForegroundColor Red; exit 1 }
    }
}

Write-Host ''
Write-Host '还原后重建并复验…'
if ((Invoke-Build) -ne 0) { Write-Host '还原后构建失败！' -ForegroundColor Red; exit 1 }
& pwsh -NoProfile -File $selfCheckScript -NoBuild 2>&1 | Out-Null
$restoredOk = $LASTEXITCODE -eq 0

Write-Host ''
$rows | ForEach-Object { Write-Host $_ }
Write-Host ''
Write-Host ("共 {0} 条变异，断言退化 {1} 条；还原后自检 {2}。" -f $mutations.Count, $regressions, $(if ($restoredOk) { '全绿' } else { '未通过' }))
if ($regressions -gt 0 -or -not $restoredOk) { exit 1 }
exit 0
