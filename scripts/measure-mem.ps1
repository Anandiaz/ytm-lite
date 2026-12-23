param(
    [string]$ProcessName = "ytm-rust"
)

$procs = Get-Process -Name $ProcessName -ErrorAction SilentlyContinue
if (-not $procs) {
    Write-Error "Process '$ProcessName' is not running."
    exit 1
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

$rows = @($rows)
$rows | Format-Table -AutoSize
Write-Output ("Process Count    : {0}" -f $rows.Count)
Write-Output ("Total Private    : {0:N2} MB" -f ($totalPrivate / 1MB))
Write-Output ("Total WorkingSet : {0:N2} MB" -f ($totalWorking / 1MB))
