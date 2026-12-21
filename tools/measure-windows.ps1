param(
    [Parameter(Mandatory = $true)][int]$AppProcessId,
    [Parameter(Mandatory = $true)][string]$Executable,
    [ValidateRange(1, 300)][int]$WarmupSeconds = 120,
    [ValidateRange(1, 300)][int]$DurationSeconds = 60,
    [ValidateRange(1, 60)][int]$IntervalSeconds = 5
)
$ErrorActionPreference = 'Stop'
function Read-ProcessTree {
    $records = @(Get-CimInstance Win32_Process -Property ProcessId, ParentProcessId, KernelModeTime, UserModeTime, WorkingSetSize)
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
    $peak = [Math]::Max($peak, $rss)
    $maxProcesses = [Math]::Max($maxProcesses, $sample.Count)
    $cpu.Add($delta / (100000 * ($at - $previousAt)))
    $previous = $sample
    $previousAt = $at
}
$cpu.Sort()
$mid = [int][Math]::Floor($cpu.Count / 2)
$median = if ($cpu.Count % 2) { $cpu[$mid] } else { ($cpu[$mid - 1] + $cpu[$mid]) / 2 }
[ordered]@{
    platform = [Environment]::OSVersion.VersionString
    binary_bytes = (Get-Item -LiteralPath $Executable).Length
    peak_tree_rss_bytes = $peak
    median_cpu_pct_one_core = [Math]::Round($median, 3)
    max_tree_processes = $maxProcesses
    samples = $cpu.Count
    warmup_seconds = $WarmupSeconds
    elapsed_seconds = [Math]::Round($timer.Elapsed.TotalSeconds, 2)
} | ConvertTo-Json
