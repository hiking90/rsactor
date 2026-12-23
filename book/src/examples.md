# Examples

This section provides practical examples demonstrating various features and patterns of the rsActor framework.

## Available Examples

### Core Patterns
- **[Basic Usage](examples/basic.md)** — Counter actor with ask, idle events and a graceful stop
- **[Async Worker](examples/async_worker.md)** — One actor hands tasks to a worker actor, which runs them in spawned tasks and sends the results back
- **[Blocking Task](examples/blocking_task.md)** — Actor that owns a `spawn_blocking` task and exchanges messages with it
- **[Actor with Timeout](examples/actor_with_timeout.md)** — Timeout handling in actor communication

### Advanced Patterns
- **[Kill Demo](examples/kill_demo.md)** — `kill()` and the `ActorResult` it leaves behind
- **[Ask Join](examples/ask_join.md)** — ask_join pattern with JoinHandle
- **[Handler Demo](examples/handler_demo.md)** — Handler traits for type-erased heterogeneous collections
- **[Weak References](examples/weak_references.md)** — `ActorWeak`: downgrade, upgrade, and an actor that stops when its last `ActorRef` is dropped
- **[Metrics](examples/metrics.md)** — Per-actor performance metrics
- **[Tracing](examples/tracing.md)** — Structured tracing and observability

### Classic Problems
- **[Dining Philosophers](examples/dining_philosophers.md)** — Classic concurrency problem solved with actors

## Running Examples

All examples are in the `examples/` directory:

```bash
# Core examples
cargo run --example basic
cargo run --example actor_async_worker
cargo run --example actor_blocking_task

# Advanced examples
cargo run --example kill_demo
cargo run --example ask_join_demo
cargo run --example handler_demo
cargo run --example weak_reference_demo

# Feature-gated examples
cargo run --example metrics_demo --features metrics
cargo run --example tracing_demo --features tracing
```

## Example Structure

Each example follows this pattern:

1. **Actor Definition**: Define the actor struct and implement the `Actor` trait (or use `#[derive(Actor)]`)
2. **Message Types**: Define messages that the actor can handle
3. **Message Handlers**: Use `#[message_handlers]` with `#[handler]` attributes
4. **Usage**: Demonstrate spawning, messaging, and lifecycle management
