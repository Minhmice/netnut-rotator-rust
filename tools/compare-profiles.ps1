# Run from PowerShell, optionally with the Visual Studio developer environment loaded.
[CmdletBinding()]
param(
    [ValidateSet('x86_64-pc-windows-msvc', 'aarch64-pc-windows-msvc', 'i686-pc-windows-msvc')]
    [string]$Target = 'x86_64-pc-windows-msvc',
    [string]$OutputDirectory = (Join-Path $PSScriptRoot '../target/profile-comparison'),
    [ValidateRange(1, 300)][int]$StartupTimeoutSeconds = 15,
    [ValidateRange(1, 300)][int]$WarmupSeconds = 2,
    [ValidateRange(1, 300)][int]$DurationSeconds = 3,
    [ValidateRange(1, 60)][int]$IntervalSeconds = 1
)
$ErrorActionPreference = 'Stop'
if ($env:OS -ne 'Windows_NT') { throw 'This comparison requires Windows.' }
if ($IntervalSeconds -gt $DurationSeconds) { throw 'IntervalSeconds must not exceed DurationSeconds.' }

$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$output = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)
$run = Join-Path $output ('{0:yyyyMMdd-HHmmss}-{1}' -f (Get-Date), [guid]::NewGuid().ToString('N').Substring(0, 8))
$buildDir = Join-Path $root 'target/profile-comparison-build'
$exeName = 'netnut-rotator-rust.exe'
$profiles = [ordered]@{
    baseline = $null
    'lto-thin' = "lto='thin'"
    'lto-fat' = "lto='fat'"
    'codegen-units-1' = 'codegen-units=1'
    'opt-level-s' = "opt-level='s'"
    'opt-level-z' = "opt-level='z'"
}
$names = @($profiles.Keys)
$binary = @{}

Push-Location $root
try {
    [void](New-Item -ItemType Directory -Path $run)
    Write-Host "Comparison artifacts: $run"
    $rustc = & rustc --version
    if ($LASTEXITCODE -ne 0) { throw 'rustc --version failed.' }
    $cargoVersion = & cargo --version
    if ($LASTEXITCODE -ne 0) { throw 'cargo --version failed.' }

    foreach ($name in $names) {
        $profileDir = Join-Path $run $name
        [void](New-Item -ItemType Directory -Path $profileDir)
        $argsForCargo = @('build', '--locked', '--release', '--bin', 'netnut-rotator-rust', '--target', $Target,
            '--target-dir', $buildDir, '--config', "profile.release.strip='symbols'")
        if ($name -notlike 'opt-level-*') { $argsForCargo += @('--config', 'profile.release.opt-level=3') }
        if ($profiles[$name]) { $argsForCargo += @('--config', "profile.release.$($profiles[$name])") }
        & cargo @argsForCargo
        if ($LASTEXITCODE -ne 0) { throw "Cargo build failed for $name (exit $LASTEXITCODE)." }
        $binary[$name] = Join-Path $profileDir $exeName
        Copy-Item -LiteralPath (Join-Path $buildDir "$Target/release/$exeName") -Destination $binary[$name]
    }

    $results = @(foreach ($pass in 1..5) {
        for ($slot = 0; $slot -lt $names.Count; $slot++) {
            # Rotate positions to avoid always sampling the baseline first.
            $name = $names[($pass - 1 + $slot) % $names.Count]
            $trial = Join-Path $run "$name/pass-$pass"
            $data = Join-Path $trial 'data'
            [void](New-Item -ItemType Directory -Path $data)
            $app = $null
            try {
                $timer = [Diagnostics.Stopwatch]::StartNew()
                $app = Start-Process -FilePath $binary[$name] -PassThru -WorkingDirectory $trial `
                    -Environment @{NETNUT_DATA_DIR=$data; NETNUT_ENV_FILE=$null; NINEROUTER_URL=$null; NINEROUTER_PASSWORD=$null}
                if (!$app.WaitForInputIdle($StartupTimeoutSeconds * 1000) -or $app.HasExited) { throw "$name startup failed" }
                $launchMs = [Math]::Round($timer.Elapsed.TotalMilliseconds, 2)

                $idleJson = & (Join-Path $PSScriptRoot 'measure-windows.ps1') -AppProcessId $app.Id `
                    -Executable $binary[$name] -WarmupSeconds $WarmupSeconds -DurationSeconds $DurationSeconds -IntervalSeconds $IntervalSeconds
                $sample = [ordered]@{
                    profile = $name
                    pass = $pass
                    position = $slot + 1
                    launch_to_input_idle_ms = $launchMs
                    idle = ConvertFrom-Json -InputObject ($idleJson -join "`n")
                }
                $sample | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $trial 'sample.json') -Encoding UTF8
                $sample
            } finally {
                if ($null -ne $app) {
                    try {
                        if (-not $app.HasExited) {
                            Stop-Process -InputObject $app -Force
                            $app.WaitForExit()
                        }
                    } finally { $app.Dispose() }
                }
            }
        }
    })

    $report = [ordered]@{
        target = $Target
        rustc = $rustc
        cargo = $cargoVersion
        settings = $profiles
        raw = $results
    }
    $reportPath = Join-Path $run 'comparison.json'
    $report | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $reportPath -Encoding UTF8
    Get-Item -LiteralPath $reportPath
} finally {
    Pop-Location
}
