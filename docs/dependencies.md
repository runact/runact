# Dependency Policy

**Status:** accepted for the 1.4 line.

Runact is **not** zero-dependency by ideology. The policy is:

> Keep the mandatory set small and proven; make integrations optional; never
> expose a dependency's types in the public API; never add Tokio to the core.

A zero-dependency rewrite was evaluated and rejected as the default. It
replaced battle-tested concurrency and observability components with in-tree
code, and review found a real frame-corruption bug in the replacement I/O
adapter. That is the maintenance cost this policy avoids.

## Mandatory core

| Crate | Why it is core |
|---|---|
| `crossbeam-channel` | Proven MPMC queues for actor mailboxes, executor queues and compute results. Concurrency correctness is not a place to hand-roll. |
| `libc` | `epoll` for the Linux/Android TCP reactor. Guarded by target `cfg`; other platforms build without `net`. |
| `thiserror` | Error boilerplate; small and widely audited. Manual impls are acceptable if it is ever removed. |

`runact-web` additionally uses `sha1` and `base64` for the RFC 6455 handshake.
Both are small, fixed-purpose crates; the alternative is a test-vector-covered
in-tree implementation, which is acceptable but not required.

## Optional integrations (default on)

| Feature | Crate | Why optional |
|---|---|---|
| `tracing` | `tracing` | Ecosystem-standard observability. A minimal build can disable it; the `telemetry` facade turns events into no-ops. |
| `serde` | `serde` | `ActorId` serialization for persistence/interop. Disable it if unused. |

## Optional integrations (default off)

| Feature | Crate | Why optional |
|---|---|---|
| `hot_code_loading` | `libloading` | Unix-only dynamic loading; most deployments do not need it. |

## Dev-only

`criterion` (benchmarks) and `tracing-subscriber` (examples/tests) are
development tools. They are not part of the published dependency graph and are
explicitly allowed.

## Rules

1. **No Tokio in Runact core.** Tokio is a complete runtime and would compete
   with Runact's execution model.
2. **No dependency types in public APIs.** Re-export-free boundaries; wrap or
   convert at the edge.
3. **Every dependency needs a reason.** Add it to this table before merging.
4. **Optional by default if it is an integration**, not a runtime primitive.
5. **Feature-gate optional code**, and test `--no-default-features` and
   `--all-features`.
6. **Audit before release:** `cargo deny check` (advisories, licenses, bans)
   and `cargo audit` in CI.
7. **Do not hand-roll** concurrency primitives, TLS, HTTP parsing, password
   hashing or serialization formats to remove a dependency.
8. **Benchmark replacements** before swapping a proven crate for in-tree code.

## Commands

```sh
cargo tree -e features                 # see what a feature actually pulls
cargo test --workspace --no-default-features
cargo test --workspace --all-features
cargo deny check
cargo audit
```

## Related

- ADR-0001 (framework architecture)
- ADR-0003 (HTTP integration; FLY, not Runact, uses hyper/Tokio)
- `CHANGELOG.md`
