param(
    [Parameter(Mandatory = $true)][string]$Repo,
    [Parameter(Mandatory = $true)][string]$Commit,
    [string]$WorkDir = (Join-Path $env:USERPROFILE 'wefton-build'),
    [switch]$RequireAll,
    [string]$TargetDir
)

foreach ($tool in @('git', 'cargo', 'rustc')) {
    if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) {
        Write-Error "Missing prerequisite: $tool"
        exit 2
    }
}
$rustInfo = @(rustc -Vv)
if ($LASTEXITCODE -ne 0 -or ($rustInfo -notcontains 'release: 1.99.1') -or
    ($rustInfo -notcontains 'host: x86_64-pc-windows-msvc')) {
    Write-Error 'Wrong rustc: expected release 1.99.1 and host x86_64-pc-windows-msvc'
    exit 2
}
$sha = @(git -C $Repo rev-parse --verify "$Commit^{commit}")
if ($LASTEXITCODE -ne 0 -or $sha.Count -ne 1) {
    Write-Error "Unknown commit: $Commit"
    exit 2
}
$sha = $sha[0]
$runDir = Join-Path $WorkDir $sha
$clone = Join-Path $runDir 'src'
try {
    New-Item -ItemType Directory -Force -Path $runDir -ErrorAction Stop | Out-Null
} catch { Write-Error "Cannot create build directory: $_"; exit 2 }
$runDir = (Resolve-Path -LiteralPath $runDir).Path
$clone = Join-Path $runDir 'src'
if (Test-Path -LiteralPath $clone) {
    $head = @(git -C $clone rev-parse HEAD)
    if ($LASTEXITCODE -ne 0 -or $head.Count -ne 1 -or $head[0] -ne $sha) {
        Write-Error 'Reused clone has the wrong HEAD'
        exit 2
    }
    $dirty = @(git -C $clone status --porcelain)
    if ($LASTEXITCODE -ne 0 -or $dirty.Count -ne 0) {
        Write-Error 'Reused clone is dirty or status failed'
        exit 2
    }
} else {
    git clone --no-hardlinks --quiet $Repo $clone
    if ($LASTEXITCODE -ne 0) { Write-Error 'Clone failed'; exit 2 }
    git -C $clone checkout --quiet --detach $sha
    if ($LASTEXITCODE -ne 0) { Write-Error 'Checkout failed'; exit 2 }
}
if ($PSBoundParameters.ContainsKey('TargetDir')) {
    if ($TargetDir -notmatch '^[A-Za-z]:[\\/]' -and $TargetDir -notmatch '^[\\/]{2}[^\\/]+[\\/][^\\/]+') {
        Write-Error "-TargetDir must be a fully qualified path (C:\dir or \\server\share\dir): $TargetDir"
        exit 2
    }
    if ((Test-Path -LiteralPath $TargetDir) -and -not (Test-Path -LiteralPath $TargetDir -PathType Container)) {
        Write-Error 'TargetDir exists and is not a directory'
        exit 2
    }
    try {
        # Cargo's fingerprints keep a shared target correct across commits; never clean it here.
        New-Item -ItemType Directory -Force -Path $TargetDir -ErrorAction Stop | Out-Null
        $target = (Resolve-Path -LiteralPath $TargetDir -ErrorAction Stop).Path
    } catch { Write-Error "Cannot create or resolve target directory: $_"; exit 2 }
} else {
    $stamp = Get-Date
    while ($true) {
        $target = Join-Path $runDir ('target-' + $stamp.ToString('yyyyMMddHHmmss'))
        if (-not (Test-Path -LiteralPath $target)) { break }
        $stamp = $stamp.AddSeconds(1)
    }
    try { New-Item -ItemType Directory -Path $target -ErrorAction Stop | Out-Null }
    catch { Write-Error "Cannot create target directory: $_"; exit 2 }
}
$env:CARGO_BUILD_JOBS = '2'
$env:RUST_TEST_THREADS = '2'
$env:CARGO_TARGET_DIR = (Resolve-Path -LiteralPath $target).Path
Remove-Item Env:CARGO_NET_OFFLINE -ErrorAction SilentlyContinue

function Read-Log([string]$Path, [int]$Tail) {
    if (-not (Test-Path -LiteralPath $Path)) { return 'unknown' }
    for ($attempt = 0; $attempt -lt 2; $attempt++) {
        try {
            if ($Tail -gt 0) { return @(Get-Content -LiteralPath $Path -Tail 60 -ErrorAction Stop) }
            return @(Get-Content -LiteralPath $Path -ErrorAction Stop)
        } catch {
            if ($attempt -eq 0) { Start-Sleep -Seconds 2 }
        }
    }
    return 'unknown'
}
function Run-Step([string]$Name, [string]$Command) {
    $log = Join-Path $runDir ($Name + '.log')
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $cmdLine = 'start "" /low /b /wait ' + $Command + ' > "' + $log + '" 2>&1 & call exit /b %^errorlevel%'
    & cmd.exe /c $cmdLine
    $code = $LASTEXITCODE
    $timer.Stop()
    return @{ Exit = $code; Seconds = [Math]::Round($timer.Elapsed.TotalSeconds, 1) }
}
$steps = @{}
foreach ($name in @('fetch', 'check', 'build', 'version')) {
    $steps[$name] = @{ Exit = 'NOT_RUN'; Seconds = 'NOT_RUN' }
}
$versionExe = Join-Path $env:CARGO_TARGET_DIR 'release\wefton.exe'
$commands = @('cargo fetch --locked')
$checkCommand = 'cargo run --quiet --frozen -p xtask -- check --frozen'
if ($RequireAll) { $checkCommand += ' --require-all' }
$commands += $checkCommand
$commands += 'cargo build --frozen -p wefton --release --features pdf'
$commands += ('"' + $versionExe + '" --version')
$names = @('fetch', 'check', 'build', 'version')
$firstExit = 0
$cloneRust = 'unknown'
Push-Location -LiteralPath $clone
try {
    $cloneRustInfo = @(rustc -Vv)
    if ($LASTEXITCODE -eq 0) {
        $releaseLines = @($cloneRustInfo | Where-Object { $_ -like 'release:*' })
        if ($releaseLines.Count -gt 0) { $cloneRust = $releaseLines[0] }
    }
    $env:CARGO_NET_OFFLINE = 'true'
    for ($i = 0; $i -lt $names.Count; $i++) {
        if ($names[$i] -eq 'version' -and -not (Test-Path -LiteralPath $versionExe)) {
            Write-Error 'Build did not produce wefton.exe'
            $firstExit = 1
            break
        }
        if ($i -gt 0) { $env:CARGO_NET_OFFLINE = 'true' }
        $steps[$names[$i]] = Run-Step $names[$i] $commands[$i]
        if ($steps[$names[$i]].Exit -ne 0) {
            $firstExit = $steps[$names[$i]].Exit
            break
        }
    }
} finally { Pop-Location }

$ubr = 'unknown'
try {
    $value = (Get-ItemProperty -LiteralPath 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion' -Name UBR -ErrorAction Stop).UBR
    if ($null -ne $value) { $ubr = $value }
} catch { }
$lockHash = 'unknown'
try { $lockHash = (Get-FileHash -LiteralPath (Join-Path $clone 'Cargo.lock') -Algorithm SHA256 -ErrorAction Stop).Hash }
catch { }
$bytes = 'NOT_PRODUCED'
if (Test-Path -LiteralPath $versionExe) { $bytes = (Get-Item -LiteralPath $versionExe).Length }
$version = 'unknown'
if ($steps['version'].Exit -ne 'NOT_RUN') {
    $versionLines = @(Read-Log (Join-Path $runDir 'version.log') 0)
    $matching = @($versionLines | Where-Object { $_ -match '^wefton ' })
    if ($matching.Count -gt 0) { $version = $matching[0] }
}
$record = @(
    "sha: $sha",
    ('date_utc: ' + [DateTime]::UtcNow.ToString('o')),
    "cargo_lock_sha256: $lockHash",
    ('builder: NATIVE_WINDOWS ' + [Environment]::OSVersion.VersionString + " UBR $ubr"),
    'image_id: NOT_APPLICABLE',
    ('rustc: ' + $cloneRust)
)
foreach ($name in $names) {
    $record += "${name}_exit: $($steps[$name].Exit)"
    $record += "${name}_seconds: $($steps[$name].Seconds)"
}
$record += "wefton_version: $version"
$record += "binary_bytes: $bytes"
$record += 'check_tail:'
if ($steps['check'].Exit -eq 'NOT_RUN') { $record += 'unknown' }
else { $record += @(Read-Log (Join-Path $runDir 'check.log') 60) }
$recordPath = Join-Path $runDir 'record.txt'
try { Set-Content -LiteralPath $recordPath -Value $record -Encoding ASCII -ErrorAction Stop }
catch { Write-Error "Cannot write record: $_"; exit 1 }
Write-Output $recordPath
exit $firstExit
