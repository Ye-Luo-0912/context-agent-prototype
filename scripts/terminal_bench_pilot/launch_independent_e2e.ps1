param(
    [Parameter(Mandatory = $true)][string]$Identity,
    [string]$EvidenceRelative = 'target',
    [switch]$LocalFixture,
    [switch]$Worker
)
$ErrorActionPreference = 'Stop'
$taskRepoRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../..'))
$taskIdentityPattern = if ($LocalFixture) { '^host-lifecycle-local-[a-z0-9-]{1,48}$' } else { '^tb[0-9]{2,3}-autonomous-e2e-[a-z0-9-]{1,60}$' }
if ($Identity -cnotmatch $taskIdentityPattern) { throw 'Invalid fresh host identity' }
if ($taskRepoRoot -match '["\r\n]' -or $taskRepoRoot -notmatch '^[A-Za-z]:\\') {
    throw 'This launcher requires a local drive workspace mounted by WSL'
}
$taskHashProvider = [Security.Cryptography.SHA256]::Create()
try {
    $taskIdentityHash = ([BitConverter]::ToString($taskHashProvider.ComputeHash([Text.Encoding]::UTF8.GetBytes($Identity)))).Replace('-', '').ToLowerInvariant().Substring(0, 24)
} finally { $taskHashProvider.Dispose() }
$taskName = 'ContextAgent-E2E-' + $taskIdentityHash
if ($EvidenceRelative -cnotmatch '^[a-zA-Z0-9][a-zA-Z0-9_/-]{0,180}$' -or $EvidenceRelative.EndsWith('/') -or $EvidenceRelative.Contains('//')) {
    throw 'Invalid repository-owned evidence directory'
}
$taskEvidenceRoot = $taskRepoRoot
foreach ($taskComponent in $EvidenceRelative.Split('/')) {
    $taskEvidenceRoot = Join-Path $taskEvidenceRoot $taskComponent
    if ((Test-Path -LiteralPath $taskEvidenceRoot) -and ((Get-Item -LiteralPath $taskEvidenceRoot).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw 'Linked evidence directory refused'
    }
}
$taskLaunchRoot = Join-Path $taskEvidenceRoot ('windows-host-' + $taskIdentityHash)
$taskDrive = $taskRepoRoot.Substring(0, 1).ToLowerInvariant()
$taskLinuxRoot = "/mnt/$taskDrive/" + $taskRepoRoot.Substring(3).Replace('\', '/')

function Write-HostFact([string]$Name, $Value, [switch]$Exclusive) {
    $taskFactPath = Join-Path $taskLaunchRoot $Name
    $taskFactTemporary = if ($Exclusive) { $taskFactPath } else { $taskFactPath + '.tmp' }
    $taskFactBytes = [Text.Encoding]::UTF8.GetBytes(($Value | ConvertTo-Json -Compress -Depth 6) + "`n")
    $taskFactMode = if ($Exclusive) { [IO.FileMode]::CreateNew } else { [IO.FileMode]::Create }
    $taskFactStream = [IO.File]::Open($taskFactTemporary, $taskFactMode, [IO.FileAccess]::Write, [IO.FileShare]::Read)
    try { $taskFactStream.Write($taskFactBytes, 0, $taskFactBytes.Length); $taskFactStream.Flush($true) }
    finally { $taskFactStream.Dispose() }
    if (-not $Exclusive) { Move-Item -LiteralPath $taskFactTemporary -Destination $taskFactPath -Force }
}

function Get-PreparedExecutionBinding {
    $taskPlanPath = Join-Path $taskEvidenceRoot ($Identity + '/plan.json')
    if (-not (Test-Path -LiteralPath $taskPlanPath)) { throw 'Prepare the concrete benchmark identity before launching' }
    $taskPlan = Get-Content -LiteralPath $taskPlanPath -Raw | ConvertFrom-Json
    $taskPlanEvidence = if ($null -eq $taskPlan.evidence_relative) { 'target' } else { $taskPlan.evidence_relative }
    if ($taskPlan.identity -cne $Identity -or $taskPlanEvidence -cne $EvidenceRelative -or $taskPlan.windows_launcher_sha256 -cne (Get-FileHash -LiteralPath $PSCommandPath -Algorithm SHA256).Hash.ToLowerInvariant()) {
        throw 'Prepared Windows launcher drift; prepare a fresh identity'
    }
    $taskRunnerPath = Join-Path $taskRepoRoot 'scripts/terminal_bench_pilot/run_autonomous_e2e.py'
    if ($taskPlan.runner_sha256 -cnotmatch '^[a-f0-9]{64}$' -or $taskPlan.runner_sha256 -cne (Get-FileHash -LiteralPath $taskRunnerPath -Algorithm SHA256).Hash.ToLowerInvariant()) {
        throw 'Prepared runner drift; no host reserved'
    }
    $taskBinding = @{ plan_sha256 = (Get-FileHash -LiteralPath $taskPlanPath -Algorithm SHA256).Hash.ToLowerInvariant(); runner_sha256 = $taskPlan.runner_sha256 }
    $taskHasProfile = $taskPlan.PSObject.Properties.Name -ccontains 'execution_profile'
    $taskHasProfileHash = $taskPlan.PSObject.Properties.Name -ccontains 'execution_profile_sha256'
    $taskProfileFiles = @{
        'next-long-6.1-sol-high-default-v1' = 'next_long_profile.py'
        'next-long-luna-high-priority-v1' = 'luna_long_profile.py'
        'bounded-long-luna-high-priority-v1' = 'bounded_long_profile.py'
        'bounded-long-terra-high-priority-v1' = 'terra_long_profile.py'
        'bounded-long-terra-medium-priority-v1' = 'terra_medium_profile.py'
        'bounded-long-magpie-glm53flash-low-default-v1' = 'magpie_glm_profile.py'
        'bounded-long-magpie-glm53flash-max-default-v3' = 'magpie_glm_max_profile.py'
        'bounded-retained-magpie-glm53flash-max-v1' = 'magpie_glm_continuation_profile.py'
        'bounded-repaired-magpie-glm53flash-max-v1' = 'magpie_glm_repaired_profile.py'
    }
    if (-not $taskHasProfile) {
        $taskOrphanProfile = @($taskProfileFiles.Values | Where-Object { $null -ne $taskPlan.controller_sha256.PSObject.Properties[$_] })
        if ($taskHasProfileHash -or $taskOrphanProfile.Count -gt 0) { throw 'Execution profile selector missing; downgrade refused' }
        return $taskBinding
    }
    if ($taskPlan.execution_profile -isnot [string] -or $taskPlan.execution_profile -cnotin $taskProfileFiles.Keys) { throw 'Unrecognized execution profile; no host reserved' }
    $taskProfileFile = $taskProfileFiles[$taskPlan.execution_profile]
    $taskControllerProfile = $taskPlan.controller_sha256.PSObject.Properties[$taskProfileFile]
    if ($taskPlan.execution_profile_sha256 -isnot [string] -or $taskPlan.execution_profile_sha256 -cnotmatch '^[a-f0-9]{64}$' -or $null -eq $taskControllerProfile -or $taskControllerProfile.Value -cne $taskPlan.execution_profile_sha256) {
        throw 'Unrecognized execution profile or profile hash drift; no host reserved'
    }
    $taskExpectedControllers = @('__init__.py', 'harbor_agent.py', 'credential_relay.py', 'outcome.py', 'passive_observer.py', 'independent_host.py', 'cached_original_environment.py', 'network_reservation.py', 'evidence_paths.py', 'quota_suspension.py', $taskProfileFile)
    if ($taskPlan.execution_profile -ceq 'bounded-retained-magpie-glm53flash-max-v1') { $taskExpectedControllers += 'retained_original_environment.py' }
    if ($taskPlan.execution_profile -ceq 'bounded-repaired-magpie-glm53flash-max-v1') { $taskExpectedControllers += @('retained_original_environment.py', 'repaired_retained_environment.py') }
    $taskActualControllers = @($taskPlan.controller_sha256.PSObject.Properties.Name)
    if ($taskActualControllers.Count -ne $taskExpectedControllers.Count -or @($taskActualControllers | Where-Object { $_ -cnotin $taskExpectedControllers }).Count -gt 0) { throw 'Execution profile controller inventory drift; no host reserved' }
    $taskCurrentProfile = Join-Path $taskRepoRoot ('scripts/terminal_bench_pilot/' + $taskProfileFile)
    $taskFrozenProfile = Join-Path $taskEvidenceRoot ($Identity + '/controller/terminal_bench_pilot/' + $taskProfileFile)
    if ($taskPlan.execution_profile_sha256 -cne (Get-FileHash -LiteralPath $taskCurrentProfile -Algorithm SHA256).Hash.ToLowerInvariant() -or $taskPlan.execution_profile_sha256 -cne (Get-FileHash -LiteralPath $taskFrozenProfile -Algorithm SHA256).Hash.ToLowerInvariant()) {
        throw 'Execution profile current/frozen hash drift; no host reserved'
    }
    $taskBinding.execution_profile = $taskPlan.execution_profile
    $taskBinding.execution_profile_sha256 = $taskPlan.execution_profile_sha256
    return $taskBinding
}

# Validate before creating a reservation, starting a scheduled task, or
# entering WSL from its worker. The selected runner reads the frozen plan.
$taskExecutionBinding = if ($LocalFixture) { @{} } else { Get-PreparedExecutionBinding }

if ($Worker) {
    if ($taskExecutionBinding.ContainsKey('execution_profile')) {
        $taskAdmission = Get-Content -LiteralPath (Join-Path $taskLaunchRoot 'windows-launch-admission.json') -Raw | ConvertFrom-Json
        if ($taskAdmission.identity -cne $Identity -or $taskAdmission.task_name -cne $taskName) { throw 'Windows host admission identity drift' }
        foreach ($taskKey in $taskExecutionBinding.Keys) {
            if ($taskAdmission.PSObject.Properties[$taskKey].Value -cne $taskExecutionBinding[$taskKey]) { throw 'Windows host execution binding drift' }
        }
    }
    Write-HostFact 'windows-host-started.json' @{ identity = $Identity; pid = $PID; owner = 'TaskScheduler'; started_at = [DateTimeOffset]::UtcNow.ToString('o') } -Exclusive
    $taskLinuxArgs = @('-d', 'Ubuntu', '-u', 'root', '--exec', 'python3', '-B',
        ($taskLinuxRoot + '/scripts/terminal_bench_pilot/independent_host.py'), '--wait', ('--identity=' + $Identity), ('--evidence-relative=' + $EvidenceRelative))
    if ($LocalFixture) { $taskLinuxArgs += @('--local-fixture', '--python=/usr/bin/python3') }
    $taskExitCode = 1
    $taskErrorType = $null
    try {
        & wsl.exe @taskLinuxArgs 1> (Join-Path $taskLaunchRoot 'wsl-console.log') 2> (Join-Path $taskLaunchRoot 'wsl-stderr.log')
        $taskExitCode = $LASTEXITCODE
    } catch { $taskErrorType = $_.Exception.GetType().Name }
    Write-HostFact 'windows-host-exit.json' @{ identity = $Identity; exit_code = $taskExitCode; error_type = $taskErrorType; finished_at = [DateTimeOffset]::UtcNow.ToString('o'); is_official_grade = $false }
    exit $taskExitCode
}

# Task Scheduler owns the Windows waiter; systemd owns the Linux runner.
# Neither service restarts or automatically replays an admitted identity.
if (Test-Path -LiteralPath $taskLaunchRoot) { throw 'Windows host identity already reserved; replay refused' }
[IO.Directory]::CreateDirectory($taskLaunchRoot) | Out-Null
$taskWindowsAdmission = @{ identity = $Identity; task_name = $taskName; automatic_restart = $false; local_fixture = [bool]$LocalFixture; admitted_at = [DateTimeOffset]::UtcNow.ToString('o') }
foreach ($taskKey in $taskExecutionBinding.Keys) { $taskWindowsAdmission[$taskKey] = $taskExecutionBinding[$taskKey] }
Write-HostFact 'windows-launch-admission.json' $taskWindowsAdmission -Exclusive
$taskShell = (Get-Process -Id $PID).Path
$taskScript = [IO.Path]::GetFullPath($PSCommandPath)
$taskArguments = '-NoLogo -NoProfile -NonInteractive -WindowStyle Hidden -File "' + $taskScript + '" -Worker -Identity ' + $Identity + ' -EvidenceRelative ' + $EvidenceRelative
if ($LocalFixture) { $taskArguments += ' -LocalFixture' }
$taskAction = New-ScheduledTaskAction -Execute $taskShell -Argument $taskArguments -WorkingDirectory $taskRepoRoot
$taskPrincipal = New-ScheduledTaskPrincipal -UserId ([Security.Principal.WindowsIdentity]::GetCurrent().User.Value) -LogonType Interactive -RunLevel Limited
$taskSeconds = if ($LocalFixture) { 120 } else { 33300 }
$taskSettings = New-ScheduledTaskSettingsSet -ExecutionTimeLimit (New-TimeSpan -Seconds $taskSeconds) -MultipleInstances IgnoreNew -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -Hidden
Register-ScheduledTask -TaskName $taskName -Action $taskAction -Principal $taskPrincipal -Settings $taskSettings | Out-Null
Start-ScheduledTask -TaskName $taskName
@{ identity = $Identity; task_name = $taskName; launch_root = $taskLaunchRoot; owner = 'TaskScheduler'; local_fixture = [bool]$LocalFixture } | ConvertTo-Json -Compress
