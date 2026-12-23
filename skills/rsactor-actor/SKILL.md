# rsactor-actor

Create a new rsactor actor with proper structure and patterns.

## When to use

Use this skill when the user wants to create a new actor using the rsactor framework.

## Actor Creation Patterns

### Pattern 1: Simple Actor (Recommended for most cases)

Use `#[derive(Actor)]` for actors without complex initialization:

```rust
use rsactor::{Actor, ActorRef, message_handlers};

// Define message types
struct MyMessage {
    data: String,
}

// Simple actor using derive macro
#[derive(Actor)]
struct MyActor {
    state: String,
    count: u32,
}

#[message_handlers]
impl MyActor {
    #[handler]
    async fn handle_my_message(&mut self, msg: MyMessage, _: &ActorRef<Self>) -> String {
        self.count += 1;
        format!("Processed: {}", msg.data)
    }
}
```

**Spawning:**
```rust
let (actor_ref, join_handle) = rsactor::spawn::<MyActor>(MyActor {
    state: "initial".to_string(),
    count: 0,
});
```

### Pattern 2: Actor with Custom Initialization

Use manual `Actor` trait implementation when you need custom `on_start` logic:

```rust
use rsactor::{Actor, ActorRef, ActorWeak, message_handlers};
use anyhow::Result;

struct MyActor {
    connection: DatabaseConnection,  // Resource that needs initialization
    count: u32,
}

// Arguments passed to spawn()
struct MyActorArgs {
    db_url: String,
}

impl Actor for MyActor {
    type Args = MyActorArgs;
    type Error = anyhow::Error;
    type IdleEvent = (); // No periodic/idle work here (see Pattern 3 for idle streams)

    async fn on_start(args: Self::Args, _actor_ref: &ActorRef<Self>) -> Result<Self, Self::Error> {
        // Complex initialization logic
        let connection = DatabaseConnection::connect(&args.db_url).await?;
        Ok(Self {
            connection,
            count: 0,
        })
    }

    // Optional: cleanup when actor stops
    // killed: true if via kill(), false if via stop()
    async fn on_stop(&mut self, _actor_ref: &ActorWeak<Self>, killed: bool) -> Result<(), Self::Error> {
        self.connection.close().await?;
        Ok(())
    }
}

#[message_handlers]
impl MyActor {
    #[handler]
    async fn handle_query(&mut self, msg: Query, _: &ActorRef<Self>) -> QueryResult {
        // Handle message
    }
}
```

### Pattern 3: Actor with Periodic Tasks

Periodic/idle work is driven by `Stream`s you register with `subscribe_idle`. Map each
stream's items to an `IdleEvent` and react to them in `on_idle`. The idle channel is
**opt-in** — spawn with `SpawnOptions::new().with_idle()`:

```rust
use rsactor::{Actor, ActorRef, ActorWeak, SpawnOptions, message_handlers, spawn_with_options};
use futures::stream::StreamExt;
use tokio::time::{interval, Duration};
use tokio_stream::wrappers::IntervalStream;

// The event type yielded by the subscribed stream(s)
#[derive(Debug, Clone, Copy)]
struct Tick;

struct PeriodicActor {
    tick_count: u32,
}

impl Actor for PeriodicActor {
    type Args = ();
    type Error = anyhow::Error;
    type IdleEvent = Tick; // required associated type

    async fn on_start(_: Self::Args, actor_ref: &ActorRef<Self>) -> Result<Self, Self::Error> {
        // Register a periodic stream; the runtime drives it and calls on_idle per tick.
        actor_ref.subscribe_idle(
            IntervalStream::new(interval(Duration::from_secs(1))).map(|_| Tick),
        )?;
        Ok(Self { tick_count: 0 })
    }

    // Called once per yielded event, but only while the mailbox is empty.
    async fn on_idle(&mut self, _event: Tick, _: &ActorWeak<Self>) -> Result<(), Self::Error> {
        self.tick_count += 1;
        println!("Tick #{}", self.tick_count);
        Ok(())
    }
}
```

**Spawning** (the idle channel must be enabled, or `subscribe_idle` errors and `on_idle` never fires):
```rust
let (actor_ref, handle) =
    spawn_with_options::<PeriodicActor>((), SpawnOptions::new().with_idle());
```

> For multiple sources, make `IdleEvent` an enum and `subscribe_idle` one stream per
> variant; dispatch on the event in `on_idle`.

## Key Rules

1. **Message types**: Define as simple structs, no trait implementation needed
2. **Handler methods**: Use `#[handler]` attribute, method name doesn't matter
3. **Handler signature**: `async fn name(&mut self, msg: MsgType, actor_ref: &ActorRef<Self>) -> ReturnType`
4. **Return type**: `()` for fire-and-forget (tell), any type for request-response (ask)
5. **Error handling**: Use `Self::Error` type in Actor trait, typically `anyhow::Error`

## Spawning and Communication

```rust
// Spawn actor
let (actor_ref, join_handle) = rsactor::spawn::<MyActor>(args);

// Fire-and-forget (tell)
actor_ref.tell(MyMessage { data: "hello".into() }).await?;

// Request-response (ask)
let response: String = actor_ref.ask(MyMessage { data: "hello".into() }).await?;

// Stop actor gracefully (stop() and kill() are infallible — no `?`)
actor_ref.stop().await;

// Wait for actor completion
let result = join_handle.await?;
match result {
    rsactor::ActorResult::Completed { actor, killed } => { /* success */ }
    rsactor::ActorResult::Failed { failure, killed } => { /* failure.phase(), failure.error() */ }
}
```

## Common Imports

```rust
use rsactor::{
    Actor,           // Core trait
    ActorRef,        // Strong reference for sending messages
    ActorWeak,       // Weak reference (used in on_idle, on_stop)
    ActorResult,     // Result of actor lifecycle
    message_handlers, // Macro for handler impl block
    spawn,           // Create actors with default options
    spawn_with_options, SpawnOptions, // Opt into the idle/priority channels (e.g. with_idle())
    // For polymorphic handler collections
    TellHandler, AskHandler, WeakTellHandler, WeakAskHandler,
    // For type-erased lifecycle management
    ActorControl, WeakActorControl,
};
```
