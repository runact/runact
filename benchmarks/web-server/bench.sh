#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

SERVER_PIN="${SERVER_PIN:-0-3}"
CLIENT_PIN="${CLIENT_PIN:-4-7}"
CONNECTIONS="${CONNECTIONS:-100}"
SECONDS_PER_RUN="${SECONDS_PER_RUN:-5}"
RUNS="${RUNS:-3}"

cargo build --release --quiet

port=19080
echo "server,path,run,rss_kb,requests,errors,rps,p50_ms,p95_ms,p99_ms"
for bin in server_sync server_async server_hyper; do
  for path in / /json /users/42; do
    for run in $(seq 1 "$RUNS"); do
      taskset -c "$SERVER_PIN" "./target/release/$bin" "127.0.0.1:$port" >/dev/null 2>&1 &
      pid=$!
      ready=0
      for _ in $(seq 1 100); do
        if curl -sf -o /dev/null --max-time 1 "http://127.0.0.1:$port/" 2>/dev/null; then
          ready=1
          break
        fi
        sleep 0.1
      done
      if [ "$ready" -ne 1 ]; then
        echo "$bin,$path,$run,0,0,0,server-not-ready,,,,"
        kill "$pid" 2>/dev/null || true
        wait "$pid" 2>/dev/null || true
        continue
      fi

      out=$(taskset -c "$CLIENT_PIN" ./target/release/load "127.0.0.1:$port" "$path" "$CONNECTIONS" "$SECONDS_PER_RUN")
      rss=$(ps -o rss= -p "$pid" | tr -d ' ')
      echo "$bin,$path,$run,$rss,$out"
      kill "$pid" 2>/dev/null || true
      wait "$pid" 2>/dev/null || true
      port=$((port + 1))
    done
  done
done
