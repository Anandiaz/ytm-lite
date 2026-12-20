param(
    [string]$ProcessName = "ytm-lite"
)

$roots = Get-Process -Name $ProcessName -ErrorAction SilentlyContinue
if (-not $roots) {
    Write-Error "Process '$ProcessName' is not running."
    exit 1
}

$allWmi = Get-CimInstance Win32_Process | Select-Object ProcessId, ParentProcessId, Name
$childrenMap = @{}
foreach ($p in $allWmi) {
    $ppid = [int]$p.ParentProcessId
    if (-not $childrenMap.ContainsKey($ppid)) {
        $childrenMap[$ppid] = New-Object System.Collections.Generic.List[int]
    }
    $childrenMap[$ppid].Add([int]$p.ProcessId)
}

$visited = New-Object System.Collections.Generic.HashSet[int]
$queue = New-Object System.Collections.Generic.Queue[int]
foreach ($r in $roots) {
    if ($visited.Add([int]$r.Id)) {
        $queue.Enqueue([int]$r.Id)
    }
}

while ($queue.Count -gt 0) {
    $curr = $queue.Dequeue()
    if ($childrenMap.ContainsKey($curr)) {
        foreach ($childPid in $childrenMap[$curr]) {
            if ($visited.Add($childPid)) {
                $queue.Enqueue($childPid)
            }
        }
    }
}

$procs = foreach ($procId in $visited) {
    Get-Process -Id $procId -ErrorAction SilentlyContinue
}

$totalPrivate = 0L
$totalWorking = 0L

$rows = foreach ($pr in ($procs | Sort-Object PrivateMemorySize64 -Descending)) {
    $privMB = [math]::Round($pr.PrivateMemorySize64 / 1MB, 2)
    $wsMB = [math]::Round($pr.WorkingSet64 / 1MB, 2)
    $totalPrivate += $pr.PrivateMemorySize64
    $totalWorking += $pr.WorkingSet64
    [PSCustomObject]@{
        PID          = $pr.Id
        Name         = $pr.ProcessName
        PrivateMB    = $privMB
        WorkingSetMB = $wsMB
    }
}

$rows | Format-Table -AutoSize
Write-Output ("Process Count    : {0}" -f $rows.Count)
Write-Output ("Total Private    : {0:N2} MB" -f ($totalPrivate / 1MB))
Write-Output ("Total WorkingSet : {0:N2} MB" -f ($totalWorking / 1MB))
