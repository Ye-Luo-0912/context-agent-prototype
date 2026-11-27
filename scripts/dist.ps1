# Build and stage the native agent and optional desktop client.
# Usage: powershell -File scripts/dist.ps1 [TargetDir] [OutputDir]
$ErrorActionPreference = "Stop"

function Invoke-Native {
    param([Parameter(Mandatory)][scriptblock]$Command)
    & $Command
    if ($LASTEXITCODE -ne 0) {
        throw "command failed with exit code ${LASTEXITCODE}: $Command"
    }
}

$targetDir = if ($args.Count -gt 0) { $args[0] } else { "target" }
$versionLine = Select-String -Path "Cargo.toml" -Pattern '^version\s*=\s*"([^"]+)"' |
    Select-Object -First 1
if (-not $versionLine -or $versionLine.Matches[0].Groups[1].Value -notmatch '^[0-9]+\.[0-9]+\.[0-9]+(?:[-+][A-Za-z0-9.+-]+)?$') {
    throw "Cargo.toml does not declare a package version"
}
$version = $versionLine.Matches[0].Groups[1].Value
$out = if ($args.Count -gt 1) { $args[1] } else { "dist/$version" }
$out = if ([IO.Path]::IsPathRooted($out)) {
    [IO.Path]::GetFullPath($out)
} else {
    [IO.Path]::GetFullPath((Join-Path (Get-Location).ProviderPath $out))
}
$leaf = [IO.Path]::GetFileName($out.TrimEnd('\', '/'))
if ([string]::IsNullOrEmpty($leaf) -or $leaf.Contains(':')) { throw "invalid package output directory" }
$parent = [IO.Path]::GetDirectoryName($out.TrimEnd('\', '/'))
[IO.Directory]::CreateDirectory($parent) | Out-Null
$parent = (Resolve-Path -LiteralPath $parent).ProviderPath
$out = Join-Path $parent $leaf

$sourceSha = "unknown (no git checkout)"
$sourceStatus = 'unknown'
$frozenRevision = $null
if (Test-Path -LiteralPath 'NATIVE_SOURCE.json') {
    $frozenRevision = python -B scripts/freeze_native_source.py --verify .
    if ($LASTEXITCODE -ne 0) { throw 'Frozen native source verification failed' }
    $sourceStatus = 'content-addressed snapshot'
} elseif (Get-Command git -ErrorAction SilentlyContinue) {
    $head = git rev-parse HEAD 2>$null
    if ($LASTEXITCODE -eq 0 -and $head) { $sourceSha = $head }
    $worktree = git status --porcelain --untracked-files=normal 2>$null
    if ($LASTEXITCODE -eq 0) {
        $sourceStatus = if ($worktree) { 'dirty' } else { 'clean' }
    }
}

$binaries = @('agent-tui', 'agent-session', 'agent-host', 'agent-context-service')
$build = @('build', '--locked', '--release', '--target-dir', $targetDir)
foreach ($name in $binaries) { $build += @('--bin', $name) }
Invoke-Native { cargo @build }

# Finish a fresh package before moving a prior version out of its way.
$stage = Join-Path $parent ('.focus-agent-dist-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $stage | Out-Null
foreach ($name in $binaries) {
    $binary = "$name.exe"
    Copy-Item -LiteralPath (Join-Path $targetDir "release/$binary") -Destination (Join-Path $stage $binary)
}
$sourceLines = @(
    "repository: context-agent-prototype",
    "rust_source_sha: $sourceSha",
    "worktree: $sourceStatus",
    "cargo_version: $version",
    "built_at: $([DateTime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ'))"
)
$source = Join-Path $stage 'SOURCE.txt'
if ($frozenRevision) {
    $verified = python -B scripts/freeze_native_source.py --verify .
    if ($LASTEXITCODE -ne 0 -or $verified -ne $frozenRevision) {throw 'Native source changed during build'}
    $sourceLines += "native_source_sha256: $frozenRevision"
}
Set-Content -LiteralPath $source -Value $sourceLines -Encoding ascii

$sdkVersion = $null
if (Get-Command dotnet -ErrorAction SilentlyContinue) {
    $sdkVersion = & {
        # Windows PowerShell 5.1 treats redirected stderr as an error record.
        # A missing compatible SDK is a normal result of this optional probe.
        $ErrorActionPreference = 'Continue'
        $versionOutput = & dotnet --version 2>$null
        if ($LASTEXITCODE -eq 0) { $versionOutput }
    }
}
if ($sdkVersion) {
    $desktop = Join-Path $stage 'desktop'
    $dotnetArtifacts = Join-Path $targetDir 'dotnet-artifacts'
    Invoke-Native { dotnet publish apps/Agent.Desktop/Agent.Desktop.csproj -c Release --artifacts-path $dotnetArtifacts -o $desktop }
    Add-Content -LiteralPath $source -Value "dotnet_sdk: $sdkVersion" -Encoding ascii
} else {
    Add-Content -LiteralPath $source -Value "desktop: NOT_RUN (no compatible .NET SDK)" -Encoding ascii
}

$checksums = Join-Path $stage 'SHA256SUMS'
$sha256 = [Security.Cryptography.SHA256]::Create()
try {
    $checksumLines = Get-ChildItem -LiteralPath $stage -Recurse -File | Sort-Object FullName | ForEach-Object {
        $stream = [IO.File]::OpenRead($_.FullName)
        try {
            $hash = [BitConverter]::ToString($sha256.ComputeHash($stream)).Replace("-", "").ToLowerInvariant()
        } finally {
            $stream.Dispose()
        }
        $relative = $_.FullName.Substring($stage.Length + 1).Replace("\", "/")
        "$hash  $relative"
    }
} finally {
    $sha256.Dispose()
}
[IO.File]::WriteAllLines($checksums, [string[]]$checksumLines, [Text.UTF8Encoding]::new($false))

$backup = $null
if (Test-Path -LiteralPath $out) {
    $prior = Get-Item -LiteralPath $out -Force
    $priorSource = Join-Path $out 'SOURCE.txt'
    if (-not $prior.PSIsContainer -or ($prior.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
        $prior.FullName -ne $out -or -not (Test-Path -LiteralPath $priorSource -PathType Leaf) -or
        -not (Select-String -LiteralPath $priorSource -Pattern '^repository: context-agent-prototype$' -Quiet)) {
        throw "existing destination is not a local agent package: $out (new staging: $stage)"
    }
    $backup = Join-Path $parent (".$leaf.previous-" + [Guid]::NewGuid().ToString('N'))
    [IO.Directory]::Move($out, $backup)
}
try {
    [IO.Directory]::Move($stage, $out)
} catch {
    if ($backup -and -not (Test-Path -LiteralPath $out)) { [IO.Directory]::Move($backup, $out) }
    throw
}
if ($backup) { Write-Output "previous dist: $backup" }
Write-Output "dist ready: $out"
Get-Content -LiteralPath (Join-Path $out 'SHA256SUMS')
