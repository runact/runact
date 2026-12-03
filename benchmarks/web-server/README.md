# runact-web-server benchmarks (M4)

**Status:** preliminary, single-machine, loopback. Not a universal claim.

This directory is a benchmark-only workspace. `hyper` and `tokio` are dev
dependencies here; neither is a dependency of `runact`, `runact-web`, or
`runact-web-server`.

## Environment

| | |
|---|---|
| CPU | Intel i5-1135G7, 4 cores / 8 threads |
| RAM | 15 GiB |
| Kernel | 6.12.113+deb13-amd64 |
| Rust | rustc 1.97.1 |
| Build | `cargo build --release` |
| Server affinity | `taskset -c 0-3` |
| Client affinity | `taskset -c 4-7` |
| Transport | loopback, HTTP/1.1, keep-alive, no TLS |
| Client | in-tree std keep-alive client (`src/bin/load.rs`) |
| Duration | 5 s per run; 100 connections × 3 runs; 500/1000 × 1 run |
| Versions | hyper 1.13 / tokio 1.54 / runact 1.4 / runact-web-server 0.1 |

Hyper is a **bare `http1` server with manual path matching** — no Axum, no
tower layers. It is an upper bound, not an identical framework comparison.
The sync server includes `runact-web` routing, 405/OPTIONS, keep-alive,
admission and shutdown; the async server additionally includes the Runact task
bridge. Async uses 4 Runact workers; hyper uses 4 Tokio workers.

## Run

```sh
cd benchmarks/web-server
./bench.sh
# or:
RUNS=3 CONNECTIONS=100 SECONDS_PER_RUN=5 ./bench.sh
```

Raw results:

- [`results/100-connections.csv`](results/100-connections.csv)
- [`results/500-connections.csv`](results/500-connections.csv)
- [`results/1000-connections.csv`](results/1000-connections.csv)

## Results — 100 connections, median of 3

| Server | Path | RPS | p50 | p95 | p99 | RSS |
|---|---|---:|---:|---:|---:|---:|
| hyper | `/` | 226,590 | 0.42 ms | 0.74 ms | 1.12 ms | 4.4 MB |
| sync | `/` | 188,006 | 0.48 ms | 0.89 ms | 1.56 ms | 11.3 MB |
| async | `/` | 114,855 | 0.94 ms | 1.21 ms | 1.52 ms | 6.9 MB |
| hyper | `/json` | 235,474 | 0.41 ms | 0.70 ms | 1.04 ms | 4.4 MB |
| sync | `/json` | 170,047 | 0.56 ms | 1.00 ms | 1.76 ms | 11.3 MB |
| async | `/json` | 103,591 | 1.00 ms | 1.39 ms | 2.03 ms | 6.0 MB |
| hyper | `/users/42` | 217,972 | 0.44 ms | 0.78 ms | 1.19 ms | 4.6 MB |
| sync | `/users/42` | 152,491 | 0.63 ms | 1.05 ms | 1.79 ms | 11.3 MB |
| async | `/users/42` | 107,498 | 0.99 ms | 1.31 ms | 1.73 ms | 5.4 MB |

## Results — single runs at higher concurrency

| Connections | Server | RPS | p50 | p95 | p99 |
|---:|---|---:|---:|---:|---:|
| 500 | hyper `/` | 227,532 | 2.08 ms | 3.77 ms | 5.30 ms |
| 500 | sync `/` | 176,921 | 2.02 ms | 4.97 ms | 6.51 ms |
| 500 | async `/` | 95,990 | 4.81 ms | 7.21 ms | 8.20 ms |
| 1000 | hyper `/` | 210,765 | 3.77 ms | 10.53 ms | 15.81 ms |
| 1000 | sync `/` | 165,647 | 2.83 ms | 6.78 ms | 9.83 ms |
| 1000 | async `/` | 110,160 | 6.45 ms | 10.61 ms | 11.65 ms |

The 1000-connection sync run has a lower p99 than hyper in this one run; that is
within single-run noise, not a claim that it is generally better.

## Interpretation

- **Hyper remains the fastest.** The sync server reaches ~67–83% of hyper at
  100 connections and ~79% at 1000; the async Runact bridge reaches ~44–52%.
- **The sync path is competitive**, but it only supports synchronous handlers.
  FLY's handlers and middleware are async, so this is not the FLY transport.
- **The async bridge costs roughly 2× vs hyper.** That is before FLY's own
  router, extractors, middleware and application work. It is not a good default
  for a performance-oriented FLY.
- **Memory:** sync uses more RSS because of thread-per-connection; async and
  hyper stay lower. At 1000 connections sync and async are both ~15 MB, hyper
  ~14 MB in this run.

## Decision

1. **Keep hyper/Tokio as FLY's production transport** (`fly-http`).
2. Keep `runact-web-server` sync mode for minimal / embedded / sync APIs where
   a dependency-light, thread-per-connection server is acceptable.
3. Keep the async Runact bridge for Runact-first applications where execution
   ownership matters more than raw RPS, and for benchmarking FLY's execution
   model.
4. Do **not** replace hyper in FLY based on these numbers.
5. Do **not** add WebSocket/TLS/streaming surface before benchmarking the
   actual FLY hybrid (hyper transport + Runact task bridge). This benchmark
   measures the two ends, not that hybrid.

## Caveats

- One machine, loopback, one CPU topology; client and server compete for
  memory bandwidth.
- Custom client, not `wrk`/`oha`; it is a legitimate second implementation but
  not independently validated.
- Single 500/1000-connection runs; 100-connection numbers are medians of 3.
- Hyper baseline has no routing framework, no 405/OPTIONS, no admission and no
  graceful shutdown; the comparison is intentionally an upper bound.
- No TLS, request bodies, streaming, database or slow-client scenarios in this
  round.
