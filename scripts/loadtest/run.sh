#!/usr/bin/env bash
# Linux/macOS counterpart of run.ps1, same parameters (PowerShell or GNU style).
# Same load test against PostgreSQL and pgrust, one after the other, each on a fresh database.
# Metrics go to Prometheus (label engine=postgres|pgrust), dashboards in Grafana, a comparison
# table in scripts/loadtest/results/compare.md.
#
#   ./scripts/loadtest/run.sh -Keep                                  # last engine stays up, login printed at the end
#   ./scripts/loadtest/run.sh                                        # 5 min each, 2000 ingest req/s, 10 query req/s
#   ./scripts/loadtest/run.sh -Engines pgrust -Duration 1m -IngestRate 5000
#   ./scripts/loadtest/run.sh --engines postgres,pgrust --duration 2m --ingest-rate 5000 --query-rate 20 --keep
set -euo pipefail

engines_arg='postgres,pgrust'
duration='5m'
ingest_rate=2000
query_rate=10
keep=0 # leave the last engine's stack running (login is printed at the end) to look at the data in the UI
while [ $# -gt 0 ]; do
    case "$1" in
        -Engines | --engines) engines_arg="$2"; shift 2 ;;
        -Duration | --duration) duration="$2"; shift 2 ;;
        -IngestRate | --ingest-rate) ingest_rate="$2"; shift 2 ;;
        -QueryRate | --query-rate) query_rate="$2"; shift 2 ;;
        -Keep | --keep) keep=1; shift ;;
        -h | --help) sed -n '2,10p' "$0"; exit 0 ;;
        *) echo "unknown argument: $1 (see --help)" >&2; exit 2 ;;
    esac
done
IFS=', ' read -r -a engines <<< "$engines_arg"
for e in "${engines[@]}"; do
    case "$e" in postgres | pgrust) ;; *) echo "unknown engine: $e (postgres | pgrust)" >&2; exit 2 ;; esac
done

export PODMAN_COMPOSE_WARNING_LOGS=false
root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root"
here="$root/scripts/loadtest"
mkdir -p "$here/results"

image_for() { case "$1" in postgres) echo docker.io/library/postgres:18-alpine ;; pgrust) echo docker.io/malisper/pgrust:v0.4-beta ;; esac; }
port="${HTTP_PORT:-8080}"
rand_hex() { od -An -N16 -tx1 /dev/urandom | tr -d ' \n'; }
# Throwaway credentials: every run starts on an empty database. Override .env values.
export POSTGRES_PASSWORD="lt-$(rand_hex)"
export ROOT_PASSWORD="Lt-$(rand_hex)"
export INGEST_RATE="$ingest_rate" QUERY_RATE="$query_rate" DURATION="$duration"
# podman-exporter mounts the Podman socket: rootful (podman machine) /run/podman/podman.sock, rootless Linux /run/user/<uid>/...
sock="$(podman info --format '{{.Host.RemoteSocket.Path}}' 2>/dev/null || true)"
export PODMAN_SOCKET="${PODMAN_SOCKET:-${sock#unix://}}"
[ -n "$PODMAN_SOCKET" ] || unset PODMAN_SOCKET

compose() { podman compose -f compose.yaml -f scripts/loadtest/compose.loadtest.yaml "$@"; }
info() { printf '\033[36m%s\033[0m\n' "$*"; }

# Prometheus re-reads this file every 5 s; the engine label tags every series scraped while it is set.
set_engine() {
    printf '[{"targets":["backend:8080"],"labels":{"engine":"%s","job":"backend"}},{"targets":["envoy:9901"],"labels":{"engine":"%s","job":"envoy","__metrics_path__":"/stats/prometheus"}},{"targets":["podman-exporter:9882"],"labels":{"engine":"%s","job":"podman"}}]' \
        "$1" "$1" "$1" > "$here/prometheus/targets.json"
}

wait_ready() {
    local deadline=$(($(date +%s) + 180))
    while [ "$(date +%s)" -lt "$deadline" ]; do
        curl -fsS -o /dev/null --max-time 3 "http://127.0.0.1:$port/api/ready" 2>/dev/null && return 0
        sleep 2
    done
    echo "backend not ready after 3 min (podman compose logs backend db)" >&2
    exit 1
}

# Instant query at epoch second $2; prints the first sample's value or NaN.
get_prom() {
    local v
    v="$(curl -fsS -G --data-urlencode "query=$1" --data-urlencode "time=$2" http://127.0.0.1:9090/api/v1/query |
        sed -n 's/.*"value":\[[^,]*,"\([^"]*\)"\].*/\1/p' || true)"
    echo "${v:-NaN}"
}

iso() { date -u +%Y-%m-%dT%H:%M:%SZ; }

set_engine idle
compose up -d prometheus podman-exporter grafana
compose build backend frontend

run_engine=() run_start=() run_end=() run_start_iso=() run_end_iso=()
for e in "${engines[@]}"; do
    info "== $e: fresh stack"
    compose rm -sf db valkey backend frontend envoy
    podman volume rm -f "cspscout-loadtest-$e" cspscout_valkey-data > /dev/null || true
    export DB_IMAGE="$(image_for "$e")" DB_VOLUME="cspscout-loadtest-$e"
    compose up -d db valkey backend frontend envoy
    wait_ready
    set_engine "$e"
    sleep 15 # label switch reaches Prometheus (5 s file refresh + 5 s scrape)
    info "== $e: k6 $duration, ingest $ingest_rate req/s, query $query_rate req/s"
    start=$(date +%s) start_iso=$(iso)
    compose run --rm k6 run --quiet --summary-export "/loadtest/results/$e-k6.json" /loadtest/k6.js ||
        echo "WARNING: k6 exited with $? for $e" >&2
    end=$(date +%s) end_iso=$(iso)
    sleep 15 # last scrapes still carry the engine label
    set_engine idle
    run_engine+=("$e") run_start+=("$start") run_end+=("$end") run_start_iso+=("$start_iso") run_end_iso+=("$end_iso")
done
[ "$keep" = 1 ] || compose rm -sf db valkey backend frontend envoy # monitoring stays up for Grafana

# --- Comparison: one Prometheus instant query per row, window = the k6 run --------------------
# "Name|PromQL": split at the first |, @E@ = engine, @S@ = window in seconds.
vc='envoy_vhost_vcluster_upstream_rq'
q_ing="engine='@E@',envoy_virtual_cluster='ingest'"
q_qry="engine='@E@',envoy_virtual_cluster=~'kpis|timeseries|topn|reports'"
rows=(
    "Ingest req/s|sum(increase(${vc}_completed{$q_ing}[@S@s]))/@S@"
    "Ingest errors %|100*sum(increase(${vc}{$q_ing,envoy_response_code!~'2..'}[@S@s]) or vector(0))/sum(increase(${vc}_completed{$q_ing}[@S@s]))"
    "Ingest p50 ms|histogram_quantile(0.5, sum by (le)(increase(${vc}_time_bucket{$q_ing}[@S@s])))"
    "Ingest p95 ms|histogram_quantile(0.95, sum by (le)(increase(${vc}_time_bucket{$q_ing}[@S@s])))"
    "Ingest p99 ms|histogram_quantile(0.99, sum by (le)(increase(${vc}_time_bucket{$q_ing}[@S@s])))"
    "Query req/s|sum(increase(${vc}_completed{$q_qry}[@S@s]))/@S@"
    "Query errors %|100*sum(increase(${vc}{$q_qry,envoy_response_code!~'2..'}[@S@s]) or vector(0))/sum(increase(${vc}_completed{$q_qry}[@S@s]))"
    "Query p50 ms|histogram_quantile(0.5, sum by (le)(increase(${vc}_time_bucket{$q_qry}[@S@s])))"
    "Query p95 ms|histogram_quantile(0.95, sum by (le)(increase(${vc}_time_bucket{$q_qry}[@S@s])))"
    "Query p99 ms|histogram_quantile(0.99, sum by (le)(increase(${vc}_time_bucket{$q_qry}[@S@s])))"
    "Reports written/s|sum(increase(cspscout_reports_written_total{engine='@E@'}[@S@s]))/@S@"
    "Reports dropped|sum(increase(cspscout_reports_dropped_total{engine='@E@'}[@S@s]))"
    "Max queue depth|max(max_over_time(cspscout_queue_depth{engine='@E@'}[@S@s]))"
    "Avg flush ms/batch|1000*sum(increase(cspscout_flush_seconds_total{engine='@E@'}[@S@s]))/sum(increase(cspscout_flushes_total{engine='@E@'}[@S@s]))"
)
for c in db backend valkey envoy; do
    rows+=("$c CPU avg (cores)|sum(rate(podman_container_cpu_seconds_total{engine='@E@',name='cspscout-$c-1'}[@S@s]))")
    rows+=("$c RAM max (MiB)|max(max_over_time(podman_container_mem_usage_bytes{engine='@E@',name='cspscout-$c-1'}[@S@s]))/2^20")
done
rows+=("db disk write (MiB)|sum(increase(podman_container_block_output_total{engine='@E@',name='cspscout-db-1'}[@S@s]))/2^20")

n=${#run_engine[@]}
header="" sep=""
for e in "${run_engine[@]}"; do header+=" | $e"; sep+="---:|"; done
md="# Load test $(date '+%Y-%m-%d %H:%M') - $duration, ingest $ingest_rate req/s, query $query_rate req/s"$'\n\n'
md+="| Metric$header |"$'\n'"|---|$sep"$'\n'
for row in "${rows[@]}"; do
    name="${row%%|*}" tpl="${row#*|}" cells=""
    for ((i = 0; i < n; i++)); do
        secs=$((run_end[i] - run_start[i]))
        q="${tpl//@E@/${run_engine[i]}}"
        v="$(get_prom "${q//@S@/$secs}" "${run_end[i]}")"
        cells+=" | $(awk -v v="$v" 'BEGIN { if (v ~ /^-?[0-9.]+([eE][-+]?[0-9]+)?$/) printf "%.1f", v; else printf "%s", v }')"
    done
    md+="| $name$cells |"$'\n'
done
from=$(((run_start[0] - 60) * 1000))
to=$(((run_end[n - 1] + 60) * 1000))
md+=$'\n'"Grafana: http://127.0.0.1:3000/d/cspscout-loadtest?from=$from&to=$to"$'\n'
md+="Client view (k6): results/<engine>-k6.json. Stop monitoring: podman compose -f compose.yaml -f scripts/loadtest/compose.loadtest.yaml down"$'\n'
printf '%s' "$md" > "$here/results/compare.md"
{
    echo "["
    for ((i = 0; i < n; i++)); do
        [ "$i" = 0 ] || echo ","
        printf '  {"engine": "%s", "start": "%s", "end": "%s"}' "${run_engine[i]}" "${run_start_iso[i]}" "${run_end_iso[i]}"
    done
    printf '\n]\n'
} > "$here/results/runs.json"
printf '\n%s\n' "$md"
if [ "$keep" = 1 ]; then
    # k6.js changes the first-login password to this in its setup.
    printf '\033[32m%s\033[0m\n' "UI (${run_engine[n - 1]}): http://localhost:$port  login: root / $ROOT_PASSWORD-Lasttest!"
fi
