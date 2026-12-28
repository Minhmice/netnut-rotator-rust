param(
    [Parameter(Mandatory = $true)][int]$AppProcessId,
    [Parameter(Mandatory = $true)][string]$Executable,
    [ValidateRange(1, 300)][int]$WarmupSeconds = 120,
    [ValidateRange(1, 300)][int]$DurationSeconds = 60,
    [ValidateRange(1, 60)][int]$IntervalSeconds = 5
)
$ErrorActionPreference = 'Stop'
function Read-ProcessTree {
    $records = @(Get-CimInstance Win32_Process -Property ProcessId, ParentProcessId, KernelModeTime, UserModeTime, WorkingSetSize, Name, CommandLine)
    if (-not ($records | Where-Object ProcessId -eq $AppProcessId)) { throw "Application process $AppProcessId exited" }
    $ids = [Collections.Generic.HashSet[uint32]]::new()
    [void]$ids.Add($AppProcessId)
    do {
        $before = $ids.Count
        foreach ($row in $records) {
            if ($ids.Contains($row.ParentProcessId)) { [void]$ids.Add($row.ProcessId) }
        }
    } while ($ids.Count -ne $before)
    $sample = @{}
    foreach ($row in $records) {
        if ($ids.Contains($row.ProcessId)) {
            $sample[$row.ProcessId] = @{
                ticks = [uint64]$row.KernelModeTime + [uint64]$row.UserModeTime
                rss = [uint64]$row.WorkingSetSize
                webview = $row.Name -ieq 'msedgewebview2.exe' -and $null -ne $row.CommandLine
                renderer = $row.Name -ieq 'msedgewebview2.exe' -and $row.CommandLine -match '(?:^|\s)--type=renderer(?:\s|$)'
            }
        }
    }
    return $sample
}
Start-Sleep -Seconds $WarmupSeconds
$timer = [Diagnostics.Stopwatch]::StartNew()
$previous = Read-ProcessTree
$previousAt = $timer.Elapsed.TotalSeconds
$cpu = [Collections.Generic.List[double]]::new()
$peak = [uint64]0
$maxProcesses = 0
$appRss = [Collections.Generic.List[double]]::new()
$rendererRss = [Collections.Generic.List[double]]::new()
$totalRss = [Collections.Generic.List[double]]::new()
$appCpu = [Collections.Generic.List[double]]::new()
$rendererCpu = [Collections.Generic.List[double]]::new()
$auxiliaryRss = [Collections.Generic.List[double]]::new()
$auxiliaryCpu = [Collections.Generic.List[double]]::new()
$ambiguous = $false
$hasRenderer = $false
while ($timer.Elapsed.TotalSeconds -lt $DurationSeconds) {
    Start-Sleep -Seconds $IntervalSeconds
    $sample = Read-ProcessTree
    $at = $timer.Elapsed.TotalSeconds
    $rss = [uint64]0
    $delta = [uint64]0
    foreach ($id in $sample.Keys) {
        $rss += $sample[$id].rss
        if ($previous.ContainsKey($id) -and $sample[$id].ticks -ge $previous[$id].ticks) {
            $delta += $sample[$id].ticks - $previous[$id].ticks
        }
    }
    $appDelta = [double]0
    $rendererDelta = [double]0
    $auxiliaryDelta = [double]0
    $rendererBytes = [uint64]0
    $auxiliaryBytes = [uint64]0
    $renderers = 0
    foreach ($id in $sample.Keys) {
        $ticks = if ($previous.ContainsKey($id) -and $sample[$id].ticks -ge $previous[$id].ticks) { $sample[$id].ticks - $previous[$id].ticks } else { 0 }
        if ($id -eq $AppProcessId) { $appDelta += $ticks }
        elseif ($sample[$id].renderer) { $renderers++; $rendererBytes += $sample[$id].rss; $rendererDelta += $ticks }
        elseif ($sample[$id].webview) { $auxiliaryBytes += $sample[$id].rss; $auxiliaryDelta += $ticks }
        else { $ambiguous = $true }
    }
    if ($renderers) { $hasRenderer = $true }
    $appRss.Add($sample[$AppProcessId].rss)
    $rendererRss.Add($rendererBytes)
    $totalRss.Add($rss)
    $appCpu.Add($appDelta / (100000 * ($at - $previousAt)))
    $rendererCpu.Add($rendererDelta / (100000 * ($at - $previousAt)))
    $auxiliaryRss.Add($auxiliaryBytes)
    $auxiliaryCpu.Add($auxiliaryDelta / (100000 * ($at - $previousAt)))
    $peak = [Math]::Max($peak, $rss)
    $maxProcesses = [Math]::Max($maxProcesses, $sample.Count)
    $cpu.Add($delta / (100000 * ($at - $previousAt)))
    $previous = $sample
    $previousAt = $at
}
$cpu.Sort()
$mid = [int][Math]::Floor($cpu.Count / 2)
$median = if ($cpu.Count % 2) { $cpu[$mid] } else { ($cpu[$mid - 1] + $cpu[$mid]) / 2 }
function Median($values) {
    $sorted = @($values | Sort-Object)
    $middle = [int][Math]::Floor($sorted.Count / 2)
    if ($sorted.Count % 2) { return $sorted[$middle] }
    return ($sorted[$middle - 1] + $sorted[$middle]) / 2
}
function Stats($rssValues, $cpuValues) {
    return [ordered]@{ median_rss_bytes = (Median $rssValues); peak_rss_bytes = (($rssValues | Measure-Object -Maximum).Maximum); median_cpu_pct_one_core = (Median $cpuValues) }
}
[ordered]@{
    platform = [Environment]::OSVersion.VersionString
    app = (Stats $appRss $appCpu)
    renderer = $(if ($hasRenderer) { Stats $rendererRss $rendererCpu } else { $null })
    auxiliary = (Stats $auxiliaryRss $auxiliaryCpu)
    attributed_total = $(if ($ambiguous) { $null } else { Stats $totalRss $cpu })
    attribution = $(if ($ambiguous) { 'unavailable: process tree includes unknown processes' } elseif ($hasRenderer) { 'application and descendant WebView2 processes' } else { 'application and any descendant WebView2 auxiliary processes; no renderer observed' })
    binary_bytes = (Get-Item -LiteralPath $Executable).Length
    peak_tree_rss_bytes = $(if ($ambiguous) { $null } else { $peak })
    median_cpu_pct_one_core = $(if ($ambiguous) { $null } else { [Math]::Round($median, 3) })
    max_tree_processes = $maxProcesses
    samples = $cpu.Count
    warmup_seconds = $WarmupSeconds
    elapsed_seconds = [Math]::Round($timer.Elapsed.TotalSeconds, 2)
} | ConvertTo-Json
