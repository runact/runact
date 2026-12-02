# Runact

A Rust-native concurrent runtime and application platform inspired by BEAM.

## Vision

Runact is one ecosystem, with multiple layers and crates. It provides the foundation for web applications, AI agents, remote AI agent servers, PaperOS, network services, background workers, CLI applications, real-time applications, and automation systems.

> **Runact is the platform. `runact-web` is Runact's web layer.**

See [Development Plan](docs/development-plan.md) for the full architecture.

## Features

- **Actor trait** — synchronous `fn handle(&mut self, msg, ctx)` with typed messages
- **Work-stealing scheduler** — per-worker `RunQueue`, steal-half protocol, reduction-based cooperative yield (task-level; actor multiplexing is not wired yet — see [Scheduler](docs/scheduler.md#implementation-status-v132))
- **Request-reply** — `Runtime::request()` with `RequestHandle::recv()`/`try_recv()`/`recv_timeout()`
- **Supervision types** — `RestartStrategy::OneForOne`, `ChildSpec`, `RestartPolicy` (policy/accounting only; runtime restart wiring pending)
- **Compute pool** — offload CPU-intensive work to a thread pool with panic isolation and cancellation
- **Timers** — one-shot and periodic with drift correction
- **Cancellation** — cooperative, wake-aware `CancellationToken` with parent→child propagation
- **Structured concurrency** — cooperative `TaskGroup` (shared cancellation token; dropping the group does not cancel children)
- **Async tasks** — native executor for standard Rust `Future`s with `Runtime::spawn_task`, awaitable `TaskHandle`, `RuntimeHandle`, graceful task draining, panic isolation, and deterministic shutdown
- **Process management** — spawn processes, stdin/stdout/stderr, exit status, timeout, cancellation
- **TCP networking** — Linux/Android `epoll` reactor plus `TcpListener`/`TcpStream` (stream I/O currently polls; `net` is cfg-gated, so other platforms build without it)
- **Resources** — type-safe capability-based resource management
- **Backpressure** — bounded mailbox with `MailboxFull` error on overflow
- **Hot code loading** (feature-gated `hot_code_loading`) — Pattern 2 dynamic supervision: load new actor module versions at runtime; version inspection is public, `DynamicSupervisor` construction still needs a public factory accessor
- **Observability** — structured logging via `tracing`

## Quick Start

```rust
use runact::{Actor, ActorId, ActorContext, ActorError, Runtime};

struct Greeter;

impl Actor for Greeter {
    type Message = String;

    fn handle(&mut self, msg: String, _ctx: &mut ActorContext) -> Result<(), ActorError> {
        println!("Hello, {}!", msg);
        Ok(())
    }
}

let mut runtime = Runtime::new().unwrap();
let id = runtime.spawn(Greeter).unwrap();
runtime.send(id, "world".to_string()).unwrap();
```

## Documentation

- [The Runact Runtime — A Reference Manual](docs/book/SUMMARY.md) — Comprehensive reference covering core concepts, the actor system, async tasks, compute pool, TCP networking, HTTP/WebSocket, message fragmentation, agent servers, REST APIs, API reference, invariants, and architectural decisions. Available as [PDF](docs/book/runact-book.pdf).
- [Development Plan](docs/development-plan.md) — Full 53-section architecture and platform vision
- [Architecture](docs/architecture.md) — Full architectural document with runtime model, invariants, and development order
- [Async Runtime](docs/async-runtime.md) — Architectural boundary: Runact schedules asynchronous work, I/O libraries define it (Future executor, task lifecycle, cancellation, timers, task groups)
- [Runtime + Networking Plan](docs/runtime-networking-plan.md) — TCP, async runtime, and remote AI agent support plan
- [Vision](docs/vision.md) — Design priorities and long-term evolution
- [Roadmap](docs/roadmap.md) — Development phases and current status
- [Getting Started](docs/guides/getting-started.md) — Walkthrough of core APIs
- [Supervision](docs/guides/supervision.md) — Supervision trees and restart strategies
- [Compute](docs/guides/compute.md) — CPU-intensive work offloading
- [Timers](docs/guides/timers.md) — One-shot and periodic timers
- [Resources](docs/guides/resources.md) — Capability-based resource management
- [Hot Code Loading](docs/hot-code-loading.md) — Pattern 2 dynamic supervision with version-aware actor spawning
- [Actor Communication Principles](docs/actor-communication.md) — 24 principles for message flow and invariants
- [Scheduler](docs/scheduler.md) — BEAM-style scheduler with work stealing
- [Runtime API](docs/runtime.md) — Top-level Runtime API reference
- [Actors](docs/actors.md) — Actor trait, ActorId, ActorContext, ownership model
- [Security](docs/security.md) — Capability-based security model
- [Object Model](docs/object-model.md) — Core runtime types reference
- [Protocol](docs/protocol.md) — Message envelope and request/reply protocol
- [API Reference](https://docs.rs/runact)

## runact-web

A companion crate providing HTTP/1.1 and WebSocket support built on top of
Runact's TCP layer:

- **`Router`** — URL routing with path parameters (`:id`), middleware chain
- **`Request`/`Response`** — HTTP/1.1 request parsing and response construction
- **`WebSocketServer`** — RFC 6455 WebSocket server with ping/pong heartbeats,
  message fragmentation/reassembly, and adapter for both `std::net::TcpStream`
  and Runact's native TCP
- **Examples**: `websocket_echo`, `websocket_chat`, `agent_server`, `agent_api`

See [examples](runact-web/examples/) and [tests](runact-web/tests/).

## MSRV

Rust 1.85 (edition 2024).

## License

MIT OR Apache-2.0

## Dependencies

Runact keeps a small, curated dependency set: proven core crates, optional
integrations, and dev-only tooling. See [docs/dependencies.md](docs/dependencies.md).
