# CPU / thread / memory sampler for build profiling (index-build-time-profile.yml). Every $Every seconds, for each
# running process named in $Names: wall time since first seen, cores used over the last interval,
# thread count, working set, and the busiest threads (cores each over the interval). Stops when
# the file $Stop exists. Prints one line per sample (the job log keeps it).
param([string[]]$Names = @('SeforimSearch.Demo', 'otzaria-reference-engine'), [int]$Every = 15, [string]$Stop = 'C:/bench/sampler.stop')
$last = @{}
$first = @{}
while (-not (Test-Path $Stop)) {
    $now = Get-Date
    foreach ($p in (Get-Process -Name $Names -ErrorAction SilentlyContinue)) {
        $key = "$($p.Name):$($p.Id)"
        $threads = @{}
        foreach ($t in $p.Threads) { try { $threads[$t.Id] = $t.TotalProcessorTime.TotalMilliseconds } catch {} }
        $cpu = $p.TotalProcessorTime.TotalMilliseconds
        if (-not $first.ContainsKey($key)) { $first[$key] = $now }
        if ($last.ContainsKey($key)) {
            $prev = $last[$key]
            $wall = ($now - $prev.Time).TotalMilliseconds
            $cores = ($cpu - $prev.Cpu) / $wall
            $busy = foreach ($id in $threads.Keys) {
                if ($prev.Threads.ContainsKey($id)) { [pscustomobject]@{ Id = $id; C = ($threads[$id] - $prev.Threads[$id]) / $wall } }
            }
            $top = ($busy | Sort-Object C -Descending | Select-Object -First 8 | ForEach-Object { '{0:F2}' -f $_.C }) -join ' '
            $since = ($now - $first[$key]).TotalMinutes
            '{0} t={1:F1} min cores={2:F2} threads={3} ws={4:F0} MB busiest threads (cores): {5}' -f $key, $since, $cores, $threads.Count, ($p.WorkingSet64 / 1MB), $top
        }
        $last[$key] = @{ Time = $now; Cpu = $cpu; Threads = $threads }
    }
    Start-Sleep -Seconds $Every
}
