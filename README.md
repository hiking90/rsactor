# rsActor
[![CI](https://github.com/hiking90/rsactor/actions/workflows/rust.yml/badge.svg)](https://github.com/hiking90/rsactor/actions/workflows/rust.yml)
[![Crates.io](https://img.shields.io/crates/v/rsactor.svg)](https://crates.io/crates/rsactor)
[![Docs.rs](https://docs.rs/rsactor/badge.svg)](https://docs.rs/rsactor)
[![Rust Version](https://img.shields.io/badge/rustc-1.85+-blue.svg)](https://blog.rust-lang.org/)

A Simple and Efficient In-Process Actor Model Implementation for Rust.

`rsActor` is a lightweight, Tokio-based actor framework in Rust focused on providing a simple and efficient actor model for local, in-process systems. It emphasizes clean message-passing semantics and straightforward actor lifecycle management while maintaining high performance for Rust applications.

**Note:** This project is actively evolving and is already being used in production products under active development. While core APIs are stable, some features may be refined in future releases.

## Core Features

### Actor System
- **Minimalist Design**: Focuses on core actor model primitives with a clean API
- **Tokio-Native**: Built for the `tokio` asynchronous runtime
- **Actor Derive Macro**: `#[derive(Actor)]` for simple actors that don't need complex initialization
- **Mailbox Capacity Next to the Actor**: declare `const MAILBOX_CAPACITY: Option<usize> = Some(64);` on the `Actor` impl so the number sits with the handlers that justify it. A capacity passed to `spawn_with_mailbox_capacity` or `SpawnOptions::mailbox_capacity` overrides it for that one spawn; `set_default_mailbox_capacity` shifts the baseline for actors that declare none

### Message Passing
| Method                           | Description                                                  |
| -------------------------------- | ------------------------------------------------------------ |
| `ask` / `ask_with_timeout`       | Send a message and asynchronously await a reply              |
| `tell` / `tell_with_timeout`     | Send a message without waiting for a reply (fire-and-forget) |
| `tell_priority` / `ask_priority` | Send through the **opt-in** priority channel (mandatory `Duration`); bypasses the regular mailbox |
| `blocking_ask` / `blocking_tell` | Blocking versions for `tokio::task::spawn_blocking` contexts or non-async threads |
| `blocking_tell_priority` / `blocking_ask_priority` | Blocking variants of the priority APIs |

- **Macro-Assisted Handlers**: `#[message_handlers]` attribute macro with `#[handler]` method attributes for automatic message handling
- **Priority Channel** (opt-in): enable via `SpawnOptions::new().with_priority()` and spawn with `spawn_with_options()`. The priority channel is a separate mpsc with fixed capacity 1 that is polled with higher priority than the regular mailbox but lower than `kill()`. Use it for short, infrequent control-plane messages (health checks, pause/resume); see `examples/priority_signal.rs`. Sustained priority traffic can starve regular handlers — the `metrics` feature exposes both counters so you can detect this.

### Actor Lifecycle
Three well-defined hooks for managing actor behavior:
- `on_start`: Initializes the actor's state (required)
- `on_idle`: Called for each event yielded by a `Stream` registered with `subscribe_idle`. It never runs at the same time as a message handler, and a waiting message is handled before a waiting idle event (see [FAQ](./docs/FAQ.md) Q22 for an exception with `tokio` older than 1.44). **Opt-in** via `SpawnOptions::with_idle()` (optional; replaced `on_run` in 0.16.0)
- `on_stop`: Cleanup before termination, with `killed` flag for graceful vs immediate (optional)

Supports **graceful termination** (`stop()`) and **immediate termination** (`kill()`) — both infallible since 0.16.0 — with the `ActorResult` enum representing lifecycle outcomes.

### Type Safety
- **Compile-Time Safety**: `ActorRef<T>` ensures message handling consistency and prevents type-related runtime errors
- **Handler Traits**: `TellHandler<M>` and `AskHandler<M, R>` enable unified management of different actor types in a single collection
- **Actor Control Traits**: `ActorControl` and `WeakActorControl` provide type-erased lifecycle management
- **Only `Send` Required**: Actor structs need `Send + 'static` and not `Sync`, enabling interior mutability types like `std::cell::Cell`

### Observability
- **Always-On Logging**: lifecycle errors, dead letters and handler errors are emitted through `tracing` with no feature flag; the `tracing` feature adds instrumentation spans and timing, the `log` feature forwards events to the `log` crate
- **Metrics Support**: Optional `metrics` feature for monitoring message counts, processing times, and actor uptime

## Why rsActor?

### Focused Scope
Unlike broader frameworks like Actix, rsActor specializes exclusively in **local, in-process actor systems**. This focused approach eliminates complexity from unused features like remote actors or clustering, resulting in a cleaner API and smaller footprint.

### Key Advantages

- **Simplicity First**: Minimal API surface with sensible defaults
- **Type-Safe by Default**: `ActorRef<T>` rejects a message without a handler at compile time; at run time each message, its handler's future and the reply of an `ask` are boxed, and the handler is called through dynamic dispatch
- **Flexible Type Erasure**: Handler traits enable managing heterogeneous actor collections without sacrificing type safety
- **Production-Ready Observability**: Integrated tracing and metrics support
- **Mutex-Free Design**: No shared locks between actors - state is isolated within each actor

## Getting Started

### 1. Add Dependency

```toml
[dependencies]
rsactor = "0.18" # Check crates.io for the latest version

# Optional: instrumentation spans and per-message timing
# rsactor = { version = "0.18", features = ["tracing"] }

# Optional: route rsactor's logs to the `log` crate (env_logger, fern, ...)
# rsactor = { version = "0.18", features = ["log"] }
```

For using the derive macros, you'll also need the `message_handlers` attribute macro which is included by default.

### 2. Message Handling with `#[message_handlers]`

rsActor uses the `#[message_handlers]` attribute macro combined with `#[handler]` method attributes for message handling. This is the **recommended** approach for all actors and offers several advantages:

- **Selective Processing**: Only methods marked with `#[handler]` are treated as message handlers.
- **Clean Separation**: Regular methods can coexist with message handlers within the same `impl` block.
- **Automatic Generation**: The macro automatically generates the necessary `Message` trait implementations.
- **Type Safety**: Message handler signatures are verified at compile time.
- **Reduced Boilerplate**: Eliminates the need to manually implement `Message` traits.

### 3. Choose Your Actor Creation Approach

#### Option A: Simple Actor with `#[derive(Actor)]`

For simple actors that don't need complex initialization logic, use the `#[derive(Actor)]` macro:

```rust
use rsactor::{Actor, ActorRef, message_handlers, spawn};

// 1. Define message types
struct Increment;
struct GetCount;

// 2. Define your actor struct and derive Actor
#[derive(Actor)]
struct CounterActor {
    count: u32,
}

// 3. Use the #[message_handlers] macro with #[handler] attributes to automatically generate Message trait implementations
#[message_handlers]
impl CounterActor {
    #[handler]
    async fn handle_increment(&mut self, _msg: Increment, _: &ActorRef<Self>) {
        self.count += 1;
    }

    #[handler]
    async fn handle_get_count(&mut self, _msg: GetCount, _: &ActorRef<Self>) -> u32 {
        self.count
    }
}

// 4. Usage
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let actor = CounterActor { count: 0 };
    let (actor_ref, _join_handle) = spawn::<CounterActor>(actor);

    actor_ref.tell(Increment).await?;
    let count = actor_ref.ask(GetCount).await?;
    println!("Count: {}", count); // Prints: Count: 1

    actor_ref.stop().await; // infallible since 0.16.0
    Ok(())
}
```

#### Option B: Custom Actor Implementation with Manual Initialization

For actors that need custom initialization logic, implement the `Actor` trait manually:

```rust
use rsactor::{Actor, ActorRef, message_handlers, spawn};
use anyhow::Result;
use tracing::info;

// Define actor struct
#[derive(Debug)] // Added Debug for printing the actor in ActorResult
struct CounterActor {
    count: u32,
}

// Implement Actor trait
impl Actor for CounterActor {
    type Args = u32; // Define an args type for actor creation
    type Error = anyhow::Error;
    type IdleEvent = (); // No idle events; `()` when on_idle is unused (since 0.16.0)

    // on_start is required and must be implemented.
    // on_idle and on_stop are optional and have default implementations.
    async fn on_start(initial_count: Self::Args, actor_ref: &ActorRef<Self>) -> Result<Self, Self::Error> {
        info!("CounterActor (id: {}) started. Initial count: {}", actor_ref.identity(), initial_count);
        Ok(CounterActor {
            count: initial_count,
        })
    }
}

// Define message types
struct Increment(u32);

// Use message_handlers macro for message handling
#[message_handlers]
impl CounterActor {
    #[handler]
    async fn handle_increment(&mut self, msg: Increment, _actor_ref: &ActorRef<Self>) -> u32 {
        self.count += msg.0;
        self.count
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt().init(); // Initialize tracing

    info!("Creating CounterActor");

    let (actor_ref, join_handle) = spawn::<CounterActor>(0u32); // Pass initial count as Args
    info!("CounterActor spawned with ID: {}", actor_ref.identity());

    let new_count: u32 = actor_ref.ask(Increment(5)).await?;
    info!("Incremented count: {}", new_count);

    actor_ref.stop().await; // infallible since 0.16.0
    info!("Stop signal sent to CounterActor (ID: {})", actor_ref.identity());

    let actor_result = join_handle.await?;
    info!(
        "CounterActor (ID: {}) task completed. Result: {:?}",
        actor_ref.identity(),
        actor_result
    );

    Ok(())
}
```

## Examples

rsActor comes with several examples that demonstrate various features and use cases:

* **[basic](./examples/basic.rs)** - Simple counter actor demonstrating core concepts with `#[message_handlers]` macro
* **[actor_with_timeout](./examples/actor_with_timeout.rs)** - Using timeouts for actor communication
* **[actor_async_worker](./examples/actor_async_worker.rs)** - Inter-actor communication with async tasks
* **[actor_task](./examples/actor_task.rs)** - Spawning an async background task from `on_start` and exchanging data with it over an mpsc channel
* **[actor_blocking_task](./examples/actor_blocking_task.rs)** - Using blocking APIs with actors
* **[dining_philosophers](./examples/dining_philosophers.rs)** - Classic concurrency problem implementation
* **[weak_reference_demo](./examples/weak_reference_demo.rs)** - Working with weak actor references and lifecycle
* **[handler_demo](./examples/handler_demo.rs)** - Using handler traits for unified actor management
* **[ask_join_demo](./examples/ask_join_demo.rs)** - Using `ask_join` for CPU/IO-bound operations
* **[priority_signal](./examples/priority_signal.rs)** - Opt-in priority channel for control-plane messages (health check, pause/resume)
* **[metrics_demo](./examples/metrics_demo.rs)** - Actor performance monitoring (requires `metrics` feature)
* **[tracing_demo](./examples/tracing_demo.rs)** - Structured logging and actor lifecycle tracing

Run any example with:
```bash
cargo run --example <example_name>
```

Every example installs a `tracing` subscriber, which shows the framework's
logs (`priority_signal` shows warnings and errors only). Add the `tracing`
feature to also get instrumentation spans and per-message timing:
```bash
cargo run --example <example_name> --features tracing
```

## Optional Features

### Logging (no feature required)

`tracing` is a required dependency, so rsActor always emits its diagnostics:

- `on_start` / `on_idle` / `on_stop` failures
- Dead letters — messages not delivered or not processed, and `ask`s whose reply was not observed (after a timeout the handler may still have run)
- Errors a handler returns for a `tell`, through the `Message::on_tell_result` override that `#[handler]` generates; the default method logs nothing

Install a `tracing` subscriber to see them; nothing else is needed.

### `log` Feature — Bridge to the `log` Crate

Applications that use `log` and `env_logger` and have no `tracing` dependency
see none of the above by default: an actor can fail its `on_start` and leave no
record. The `log` feature enables tracing's own `log` bridge (tracing's `log`
feature, not `log-always`), so tracing's forwarding rules apply unchanged: the
`log` records tracing produces for its events and spans reach the `log` crate
(see [Emitting `log` Records](https://docs.rs/tracing/0.1/tracing/#emitting-log-records)
for the exact set, targets and levels), from every crate in the build that
emits through `tracing`, **until a `tracing` dispatcher (global or scoped) is
first set in the process**. rsactor creates spans only with the `tracing`
feature. Adding a subscriber later turns the bridge off for the rest of the
process, so events are never duplicated.

```toml
[dependencies]
rsactor = { version = "0.18", features = ["log"] }
env_logger = "0.11"
```

<!-- doctest-ignore: `env_logger` is not a dependency of the doctest harness -->
```rust,ignore
fn main() {
    // Without `RUST_LOG`, env_logger shows only errors unless told otherwise.
    let env = env_logger::Env::default().default_filter_or("warn");
    env_logger::Builder::from_env(env).init();
    // rsactor's warn!/error! events now arrive as log records.
}
```

### Tracing Feature — Instrumentation Spans

The `tracing` **feature** is narrower than the crate of the same name. It adds
`#[tracing::instrument]` spans around the lifecycle and message-dispatch paths,
plus one `DEBUG` event per handled message with its processing time:

- Actor lifecycle events (start, stop, termination scenarios)
- Message sending and handling with timing information
- Reply processing and error handling
- Performance metrics (message processing duration)

```toml
[dependencies]
rsactor = { version = "0.18", features = ["tracing"] }
tracing = "0.1"
tracing-subscriber = "0.3"
```

All examples include tracing support. Here's the recommended initialization pattern:

```rust
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Initialize tracing subscriber
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_target(false)
        .init();

    // Your actor code here...
    Ok(())
}
```

Run any example with tracing enabled:
```bash
cargo run --example basic --features tracing
```

### Deadlock Detection

rsActor includes built-in runtime deadlock detection for `ask` cycles. When enabled, the framework maintains a wait-for graph and detects circular dependencies *before* they cause a deadlock.

```text
Actor A handler: actor_ref_b.ask(msg).await  ← waiting for B's reply
Actor B handler: actor_ref_a.ask(msg).await  ← waiting for A's reply
→ Deadlock detected! Panic with cycle path: A(#1) -> B(#2) -> A(#1)
```

**Activation**: Enabled automatically with the `deadlock-detection` feature flag:

```toml
[dependencies]
rsactor = { version = "0.18", features = ["deadlock-detection"] }
```

Detected scenarios include self-ask, 2-actor cycles (A → B → A), and indirect chains (A → B → C → A). When a cycle is found, the framework panics with a descriptive message showing the full cycle path, because deadlocks are design errors that should be fixed during development.

For more details, see the [Deadlock Detection Guide](./docs/deadlock_detection.md).

## Handler Traits

Handler traits (`TellHandler`, `AskHandler`, `WeakTellHandler`, `WeakAskHandler`) enable unified management of different actor types handling the same message in a single collection. See the [Handler Traits Documentation](./docs/handler_traits_design.md) for details.

## Actor Control Traits

Actor control traits (`ActorControl`, `WeakActorControl`) provide type-erased lifecycle management for different actor types in a single collection. Handler traits provide `as_control()` and `as_weak_control()` methods to access lifecycle operations.

## Documentation

- **[User Guide](https://hiking90.github.io/rsactor/)** - The book: concepts, the guides below and a walk-through of each example
- **[Getting Started](./docs/getting_started.md)** - Quick start guide
- **[Actor Model](./docs/actor_model.md)** - Actor model concepts
- **[Architecture](./docs/Architecture.md)** - System architecture overview
- **[Best Practices](./docs/best_practices.md)** - Recommended patterns and practices
- **[Debugging Guide](./docs/debugging_guide.md)** - Error handling, dead letter tracking, and troubleshooting
- **[Deadlock Detection](./docs/deadlock_detection.md)** - Runtime deadlock detection for `ask` cycles
- **[Metrics Guide](./docs/metrics.md)** - Actor performance monitoring
- **[Tracing Guide](./docs/tracing.md)** - Detailed observability with tracing
- **[`tell` Error Logging](./docs/tell_error_logging.md)** - How an error returned by a `tell` handler reaches the log
- **[FAQ](./docs/FAQ.md)** - Common questions and answers
- **[rsactor-graph](./rsactor-graph/README.md)** - Command-line tool in this repository that draws an application's actor topology (actors, messages, spawns, sends) as JSON, DOT or SVG by static analysis

## Contributing

We welcome contributions! Here's how to get started:

### Development Setup

```bash
git clone https://github.com/hiking90/rsactor.git
cd rsactor

# Run tests
cargo test --all-features

# Run examples
cargo run --example basic

# With tracing
cargo run --example basic --features tracing
```

### Code Quality

Before submitting a PR, ensure:

```bash
cargo fmt                                                    # Format code
cargo clippy --all-targets --all-features -- -D warnings    # Lint check
cargo test --all-features                                    # All tests pass
```

### Ways to Contribute

- Bug reports and fixes
- Documentation improvements
- New examples
- Performance optimizations
- Feature requests

## Claude Code Skills

rsActor provides [Claude Code](https://claude.ai/code) skills to help AI assistants write correct rsactor code.

### Installation

```bash
# Global installation (recommended)
curl -sSL https://raw.githubusercontent.com/hiking90/rsactor/main/install-skills.sh | bash

# Project-local installation
curl -sSL https://raw.githubusercontent.com/hiking90/rsactor/main/install-skills.sh | bash -s -- --local
```

### Available Skills

- **rsactor-actor**: Create new actors with proper patterns
- **rsactor-handler**: Add message handlers to existing actors
- **rsactor-guide**: API reference and troubleshooting guide

## License

This project is licensed under the Apache License 2.0. See the [LICENSE-APACHE](LICENSE-APACHE) file for details.

