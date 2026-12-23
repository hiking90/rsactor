# Getting Started with rsActor

This guide will help you get started with rsActor, a lightweight, Tokio-based actor framework for Rust.

## Installation

Add rsActor to your `Cargo.toml`:

```toml
[dependencies]
rsactor = "0.18"  # Check crates.io for the latest version

# Optional: add tracing spans around sends and the actor's task
# rsactor = { version = "0.18", features = ["tracing"] }
```

## Your First Actor

Let's create a simple counter actor that demonstrates the core concepts:

### Option A: Using the Actor Derive Macro (Recommended for Simple Actors)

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

// 3. Use the message_handlers macro for automatic message handling
#[message_handlers]
impl CounterActor {
    #[handler]
    async fn handle_increment(&mut self, _msg: Increment, _: &ActorRef<Self>) -> () {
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

    // Send messages to the actor
    actor_ref.tell(Increment).await?;
    let count = actor_ref.ask(GetCount).await?;
    println!("Count: {}", count); // Prints: Count: 1

    actor_ref.stop().await;
    Ok(())
}
```

### Option B: Manual Actor Implementation (for Complex Initialization)

For actors that need complex initialization logic:

```rust,no_run
use rsactor::{Actor, ActorRef, ActorWeak, SpawnOptions, message_handlers, spawn_with_options};
use anyhow::Result;
use futures::stream::StreamExt;
use std::time::Duration;
use tokio_stream::wrappers::IntervalStream;

// Idle event delivered to on_idle on every tick
#[derive(Debug, Clone, Copy)]
struct Heartbeat;

// Define actor struct
struct CounterActor {
    count: u32,
    name: String,
}

// Implement Actor trait for complex initialization
impl Actor for CounterActor {
    type Args = (u32, String); // Tuple of initial count and name
    type Error = anyhow::Error;
    // IdleEvent is the type yielded by streams registered via subscribe_idle
    type IdleEvent = Heartbeat;

    // on_start is required - this is where the actor instance is created
    async fn on_start(args: Self::Args, actor_ref: &ActorRef<Self>) -> Result<Self, Self::Error> {
        let (initial_count, name) = args;
        println!("CounterActor '{}' (ID: {}) starting with count: {}",
                 name, actor_ref.identity(), initial_count);

        // Register a stream of idle events; the runtime drives it and calls
        // on_idle for each yielded `Heartbeat`. Requires `with_idle()` at spawn.
        actor_ref.subscribe_idle(
            IntervalStream::new(tokio::time::interval(Duration::from_secs(1)))
                .map(|_| Heartbeat),
        )?;

        Ok(CounterActor {
            count: initial_count,
            name,
        })
    }

    // on_idle is optional - called for each event yielded by a subscribed idle stream
    async fn on_idle(&mut self, _event: Heartbeat, _actor_weak: &ActorWeak<Self>) -> Result<(), Self::Error> {
        println!("Actor '{}' heartbeat - current count: {}", self.name, self.count);
        Ok(())
    }

    // on_stop is optional - called when the actor is terminating
    async fn on_stop(&mut self, _actor_weak: &ActorWeak<Self>, killed: bool) -> Result<(), Self::Error> {
        println!("Actor '{}' stopping (killed: {}), final count: {}",
                 self.name, killed, self.count);
        Ok(())
    }
}

// Define message types
struct IncrementMsg(u32);
struct GetCountMsg;

// Use message_handlers macro
#[message_handlers]
impl CounterActor {
    #[handler]
    async fn handle_increment(&mut self, msg: IncrementMsg, _: &ActorRef<Self>) -> u32 {
        self.count += msg.0;
        println!("Actor '{}' incremented by {}, new count: {}",
                 self.name, msg.0, self.count);
        self.count
    }

    #[handler]
    async fn handle_get_count(&mut self, _msg: GetCountMsg, _: &ActorRef<Self>) -> u32 {
        self.count
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    // Spawn actor with initialization arguments. `with_idle()` enables the idle
    // channel so subscribe_idle streams are driven and on_idle fires.
    let (actor_ref, join_handle) =
        spawn_with_options::<CounterActor>((10, "MyCounter".to_string()), SpawnOptions::new().with_idle());

    // Allow actor to run and emit heartbeats
    tokio::time::sleep(std::time::Duration::from_millis(2500)).await;

    // Send messages
    let new_count = actor_ref.ask(IncrementMsg(5)).await?;
    println!("Received count: {}", new_count);

    let current_count = actor_ref.ask(GetCountMsg).await?;
    println!("Current count: {}", current_count);

    // Gracefully stop the actor
    actor_ref.stop().await;

    // Wait for actor to complete and check the result
    match join_handle.await? {
        rsactor::ActorResult::Completed { actor, killed } => {
            println!("Actor completed successfully. Final count: {}, killed: {}",
                     actor.count, killed);
        }
        rsactor::ActorResult::Failed { failure, .. } => {
            println!("Actor failed during {}: {}", failure.phase(), failure.error());
        }
    }

    Ok(())
}
```

## Core Concepts

### Actor Lifecycle

1. **`on_start`** (required): Creates the actor instance from initialization arguments
2. **`on_idle`** (optional): Idle handler driven by `Stream`s registered via `ActorRef::subscribe_idle`; called once per yielded event and returns `Result<(), Error>`. Opt-in by spawning with `SpawnOptions::new().with_idle()`
3. **`on_stop`** (optional): Cleanup logic when the actor terminates

### Message Passing

- **`tell`**: Fire-and-forget messaging
- **`ask`**: Request-reply messaging
- **`tell_with_timeout`/`ask_with_timeout`**: Variants with timeout support
- **`blocking_tell`/`blocking_ask`**: Blocking variants for a thread that may block, such as a `spawn_blocking` thread or one outside any Tokio runtime. A thread that drives a `current_thread` runtime may not: there the call panics when it would have to wait

### Actor Termination

- **`stop()`**: Graceful shutdown - the actor handles the messages that were queued before the stop signal, then stops
- **`kill()`**: Immediate termination - drops queued messages and stops. Cooperative, not preemptive: a handler that is already running finishes first (`kill()` cannot interrupt an in-flight `.await`)

Both return as soon as the signal is queued. To wait until the actor has stopped, await the `JoinHandle` that `spawn` returned, or `actor_ref.wait_stopped()`.

### Type Safety

rsActor provides strong compile-time type safety:

<!-- doctest
use rsactor::{message_handlers, Actor, ActorRef};

#[derive(Actor)]
struct CounterActor {
    count: u32,
}
struct IncrementMsg(u32);

#[message_handlers]
impl CounterActor {
    #[handler]
    async fn handle_increment(&mut self, msg: IncrementMsg, _: &ActorRef<Self>) -> u32 {
        self.count += msg.0;
        self.count
    }
}

async fn example(actor_ref: ActorRef<CounterActor>) -> rsactor::Result<()> {
{block}
Ok(())
}
-->

```rust
// This will compile - CounterActor handles IncrementMsg
let count: u32 = actor_ref.ask(IncrementMsg(5)).await?;

// This will NOT compile - CounterActor doesn't handle this message type
// let result = actor_ref.ask("invalid message").await?; // Compile error!
```

## Next Steps

- Learn about [advanced features](https://github.com/hiking90/rsactor/blob/main/docs/Architecture.md) like actor lifecycle management
- Explore [tracing support](./tracing.md) for production observability
- Check out the [examples](https://github.com/hiking90/rsactor/tree/main/examples) directory for more complex use cases
- Read the [FAQ](./FAQ.md) for common questions and best practices

## Optional Features

### Tracing Support

rsActor logs through the `tracing` crate whether or not a feature is enabled: lifecycle events, the steps of a send, dead letters and handler errors. The `tracing` feature adds spans around the send methods and the actor's task, and one `DEBUG` event per handled message with its processing time:

```toml
[dependencies]
rsactor = { version = "0.18", features = ["tracing"] }
tracing = "0.1"
tracing-subscriber = "0.3"
```

Initialize a subscriber in your application to see either:

<!-- doctest -->

```rust
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Initialize tracing
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_target(false)
        .init();

    // Your actor code here...
    Ok(())
}
```

See the [tracing guide](./tracing.md) for the spans and the events.
