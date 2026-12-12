<#
.SYNOPSIS
  Same load test against PostgreSQL and pgrust, one after the other, each on a fresh database.
  Metrics go to Prometheus (label engine=postgres|pgrust), dashboards in Grafana, a comparison
  table in scripts/loadtest/results/compare.md.
.EXAMPLE
  ./scripts/loadtest/run.ps1 -Keep                             # last engine stays up, login printed at the end
  ./scripts/loadtest/run.ps1                                   # 5 min each, 2000 ingest req/s, 10 query req/s
  ./scripts/loadtest/run.ps1 -Engines pgrust -Duration 1m -IngestRate 5000
#>
param(
    [string[]]$Engines = @('postgres', 'pgrust'),
    [string]$Duration = '5m',
    [int]$IngestRate = 2000,
    [int]$QueryRate = 10,
    # Leave the last engine's stack running (login is printed at the end) to look at the data in the UI.
    [switch]$Keep
)
# Continue, not Stop: Windows PowerShell 5.1 turns compose's progress output on stderr into errors. Exit codes are checked.
$ErrorActionPreference = 'Continue'
$env:PODMAN_COMPOSE_WARNING_LOGS = 'false'
$root = Resolve-Path "$PSScriptRoot/../.."
Set-Location $root
$here = "$root/scripts/loadtest"
New-Item -ItemType Directory -Force "$here/results" | Out-Null

$images = @{ postgres = 'docker.io/library/postgres:18-alpine'; pgrust = 'docker.io/malisper/pgrust:v0.4-beta' }
$port = if ($env:HTTP_PORT) { $env:HTTP_PORT } else { '8080' }
# Throwaway credentials: every run starts on an empty database. Override .env values.
$env:POSTGRES_PASSWORD = "lt-$([guid]::NewGuid())"
$env:ROOT_PASSWORD = "Lt-$([guid]::NewGuid())"
$env:INGEST_RATE = $IngestRate; $env:QUERY_RATE = $QueryRate; $env:DURATION = $Duration

function Compose { podman compose -f compose.yaml -f scripts/loadtest/compose.loadtest.yaml @args; if ($LASTEXITCODE) { throw "compose $args failed" } }

# Prometheus re-reads this file every 5 s; the engine label tags every series scraped while it is set.
function Set-Engine([string]$engine) {
    $t = "[{`"targets`":[`"backend:8080`"],`"labels`":{`"engine`":`"$engine`",`"job`":`"backend`"}}," +
         "{`"targets`":[`"envoy:9901`"],`"labels`":{`"engine`":`"$engine`",`"job`":`"envoy`",`"__metrics_path__`":`"/stats/prometheus`"}}," +
         "{`"targets`":[`"podman-exporter:9882`"],`"labels`":{`"engine`":`"$engine`",`"job`":`"podman`"}}]"
    [IO.File]::WriteAllText("$here/prometheus/targets.json", $t) # no BOM
}

function Wait-Ready {
    $deadline = (Get-Date).AddMinutes(3)
    while ((Get-Date) -lt $deadline) {
        try { if ((Invoke-WebRequest -UseBasicParsing "http://127.0.0.1:$port/api/ready" -TimeoutSec 3).StatusCode -eq 200) { return } } catch {}
        Start-Sleep 2
    }
    throw "backend not ready after 3 min (podman compose logs backend db)"
}

function Get-Prom([string]$q, [datetime]$at) {
    $u = "http://127.0.0.1:9090/api/v1/query?query=$([uri]::EscapeDataString($q))&time=$([DateTimeOffset]$at.ToUniversalTime() | ForEach-Object ToUnixTimeSeconds)"
    $r = (Invoke-WebRequest -UseBasicParsing $u).Content | ConvertFrom-Json
    if ($r.data.result.Count) { [double]$r.data.result[0].value[1] } else { [double]::NaN }
}

Set-Engine 'idle'
Compose up -d prometheus podman-exporter grafana
Compose build backend frontend

$runs = @()
foreach ($e in $Engines) {
    Write-Host "== ${e}: fresh stack" -ForegroundColor Cyan
    Compose rm -sf db valkey backend frontend envoy
    podman volume rm -f "cspscout-loadtest-$e" cspscout_valkey-data | Out-Null
    $env:DB_IMAGE = $images[$e]; $env:DB_VOLUME = "cspscout-loadtest-$e"
    Compose up -d db valkey backend frontend envoy
    Wait-Ready
    Set-Engine $e
    Start-Sleep 15 # label switch reaches Prometheus (5 s file refresh + 5 s scrape)
    Write-Host "== ${e}: k6 $Duration, ingest $IngestRate req/s, query $QueryRate req/s" -ForegroundColor Cyan
    $start = Get-Date
    podman compose -f compose.yaml -f scripts/loadtest/compose.loadtest.yaml run --rm k6 run --quiet `
        --summary-export "/loadtest/results/$e-k6.json" /loadtest/k6.js
    if ($LASTEXITCODE) { Write-Warning "k6 exited with $LASTEXITCODE for $e" }
    $end = Get-Date
    Start-Sleep 15 # last scrapes still carry the engine label
    Set-Engine 'idle'
    $runs += [pscustomobject]@{ engine = $e; start = $start; end = $end }
}
if (-not $Keep) { Compose rm -sf db valkey backend frontend envoy } # monitoring stays up for Grafana

# --- Comparison: one Prometheus instant query per row, window = the k6 run --------------------
$vc = 'envoy_vhost_vcluster_upstream_rq'
$rows = [ordered]@{
    'Ingest req/s'               = { param($s) "sum(increase(${vc}_completed{engine='$e',envoy_virtual_cluster='ingest'}[${s}s]))/$s" }
    'Ingest errors %'            = { param($s) "100*sum(increase(${vc}{engine='$e',envoy_virtual_cluster='ingest',envoy_response_code!~'2..'}[${s}s]) or vector(0))/sum(increase(${vc}_completed{engine='$e',envoy_virtual_cluster='ingest'}[${s}s]))" }
    'Ingest p50 ms'              = { param($s) "histogram_quantile(0.5, sum by (le)(increase(${vc}_time_bucket{engine='$e',envoy_virtual_cluster='ingest'}[${s}s])))" }
    'Ingest p95 ms'              = { param($s) "histogram_quantile(0.95, sum by (le)(increase(${vc}_time_bucket{engine='$e',envoy_virtual_cluster='ingest'}[${s}s])))" }
    'Ingest p99 ms'              = { param($s) "histogram_quantile(0.99, sum by (le)(increase(${vc}_time_bucket{engine='$e',envoy_virtual_cluster='ingest'}[${s}s])))" }
    'Query req/s'                = { param($s) "sum(increase(${vc}_completed{engine='$e',envoy_virtual_cluster=~'kpis|timeseries|topn|reports'}[${s}s]))/$s" }
    'Query errors %'             = { param($s) "100*sum(increase(${vc}{engine='$e',envoy_virtual_cluster=~'kpis|timeseries|topn|reports',envoy_response_code!~'2..'}[${s}s]) or vector(0))/sum(increase(${vc}_completed{engine='$e',envoy_virtual_cluster=~'kpis|timeseries|topn|reports'}[${s}s]))" }
    'Query p50 ms'               = { param($s) "histogram_quantile(0.5, sum by (le)(increase(${vc}_time_bucket{engine='$e',envoy_virtual_cluster=~'kpis|timeseries|topn|reports'}[${s}s])))" }
    'Query p95 ms'               = { param($s) "histogram_quantile(0.95, sum by (le)(increase(${vc}_time_bucket{engine='$e',envoy_virtual_cluster=~'kpis|timeseries|topn|reports'}[${s}s])))" }
    'Query p99 ms'               = { param($s) "histogram_quantile(0.99, sum by (le)(increase(${vc}_time_bucket{engine='$e',envoy_virtual_cluster=~'kpis|timeseries|topn|reports'}[${s}s])))" }
    'Reports written/s'          = { param($s) "sum(increase(cspscout_reports_written_total{engine='$e'}[${s}s]))/$s" }
    'Reports dropped'            = { param($s) "sum(increase(cspscout_reports_dropped_total{engine='$e'}[${s}s]))" }
    'Max queue depth'            = { param($s) "max(max_over_time(cspscout_queue_depth{engine='$e'}[${s}s]))" }
    'Avg flush ms/batch'         = { param($s) "1000*sum(increase(cspscout_flush_seconds_total{engine='$e'}[${s}s]))/sum(increase(cspscout_flushes_total{engine='$e'}[${s}s]))" }
}
foreach ($c in 'db', 'backend', 'valkey', 'envoy') {
    $n = "cspscout-$c-1"
    $rows["$c CPU avg (cores)"] = [scriptblock]::Create("param(`$s) `"sum(rate(podman_container_cpu_seconds_total{engine='`$e',name='$n'}[`${s}s]))`"")
    $rows["$c RAM max (MiB)"] = [scriptblock]::Create("param(`$s) `"max(max_over_time(podman_container_mem_usage_bytes{engine='`$e',name='$n'}[`${s}s]))/2^20`"")
}
$rows['db disk write (MiB)'] = { param($s) "sum(increase(podman_container_block_output_total{engine='$e',name='cspscout-db-1'}[${s}s]))/2^20" }

$md = "# Load test $(Get-Date -Format 'yyyy-MM-dd HH:mm') - $Duration, ingest $IngestRate req/s, query $QueryRate req/s`n`n"
$md += "| Metric | $(($runs.engine) -join ' | ') |`n|---|$('---:|' * $runs.Count)`n"
foreach ($name in $rows.Keys) {
    $cells = foreach ($r in $runs) {
        $e = $r.engine
        $secs = [int]($r.end - $r.start).TotalSeconds
        '{0:N1}' -f (Get-Prom (& $rows[$name] $secs) $r.end)
    }
    $md += "| $name | $($cells -join ' | ') |`n"
}
$from = [DateTimeOffset]$runs[0].start.AddMinutes(-1) | ForEach-Object ToUnixTimeMilliseconds
$to = [DateTimeOffset]$runs[-1].end.AddMinutes(1) | ForEach-Object ToUnixTimeMilliseconds
$md += "`nGrafana: http://127.0.0.1:3000/d/cspscout-loadtest?from=$from&to=$to`n"
$md += "Client view (k6): results/<engine>-k6.json. Stop monitoring: podman compose -f compose.yaml -f scripts/loadtest/compose.loadtest.yaml down`n"
[IO.File]::WriteAllText("$here/results/compare.md", $md)
$runs | ConvertTo-Json | Set-Content "$here/results/runs.json"
Write-Host "`n$md"
if ($Keep) {
    # k6.js changes the first-login password to this in its setup.
    Write-Host "UI ($($runs[-1].engine)): http://localhost:$port  login: root / $($env:ROOT_PASSWORD)-Lasttest!" -ForegroundColor Green
}
