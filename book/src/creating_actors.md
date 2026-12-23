# Creating Actors

`rsActor` provides flexible ways to define and spawn actors. The core of actor creation revolves around implementing the `Actor` trait and then using spawn functions to bring actors to life.

## Actor Creation Methods

There are several approaches to creating actors in rsActor:

### 1. Manual Implementation
Implement the `Actor` trait manually for full control over initialization and lifecycle. `DbConnection` stands for a type of your application:

<!-- doctest
use rsactor::{Actor, ActorRef};

struct DbConnection;

impl DbConnection {
    async fn connect(_conn_str: &str) -> anyhow::Result<Self> {
        Ok(DbConnection)
    }
}
-->

```rust
struct DatabaseActor {
    connection: DbConnection,
}

impl Actor for DatabaseActor {
    type Args = String; // connection string
    type Error = anyhow::Error;
    type IdleEvent = ();

    async fn on_start(conn_str: Self::Args, _: &ActorRef<Self>) -> Result<Self, Self::Error> {
        let connection = DbConnection::connect(&conn_str).await?;
        Ok(Self { connection })
    }
}
```

### 2. Derive Macro
Use `#[derive(Actor)]` for simple actors that don't need complex initialization:

<!-- doctest
use rsactor::Actor;
use std::collections::HashMap;
-->

```rust
#[derive(Actor)]
struct CacheActor {
    data: HashMap<String, String>,
}
```

## Spawning Actors

Once you've defined an actor, spawn it using one of these functions. Each returns the actor's `ActorRef` and the `JoinHandle` of its task:

<!-- doctest
use rsactor::{spawn, spawn_with_mailbox_capacity, spawn_with_options, Actor, SpawnOptions};

#[derive(Actor)]
struct MyActor;

async fn example() {
{block}
}
-->

```rust
// Basic spawning
let (actor_ref, join_handle) = spawn::<MyActor>(MyActor);

// Spawning with custom mailbox capacity
let (actor_ref, join_handle) = spawn_with_mailbox_capacity::<MyActor>(MyActor, 1000);

// Spawning with the idle channel, which `on_idle` needs
let (actor_ref, join_handle) =
    spawn_with_options::<MyActor>(MyActor, SpawnOptions::new().with_idle());
```

The first argument is the actor's `Args`. For an actor made with `#[derive(Actor)]`, as `MyActor` is here, that is the actor value itself.

## Actor Categories

### Basic Actors
Simple actors that process messages and maintain state without complex background tasks.

### Async Actors
Actors whose work is asynchronous beyond answering a message at once:
- Handlers that `.await` network I/O, database queries or file system operations
- Handlers that start Tokio tasks and receive their results as messages
- Periodic work with timers: the actor registers a stream with `ActorRef::subscribe_idle`, handles each of its events in `on_idle`, and is spawned with `SpawnOptions::new().with_idle()`

### Blocking Task Actors
Actors designed to handle CPU-intensive or blocking operations that might block the async runtime:
- Heavy computations
- Synchronous I/O
- Legacy blocking APIs
- CPU-bound algorithms

## Key Concepts

### Actor Arguments (`Args`)
The `Args` associated type defines what data is needed to initialize your actor:
- `Self` - Pass the entire actor struct as initialization data
- Custom types - Define specific initialization parameters
- `()` - No initialization data needed

### Error Handling
The `Error` associated type is the error that the lifecycle methods `on_start`, `on_idle` and `on_stop` return. It must implement `Send + Display + Debug`:
- `anyhow::Error` - General error handling
- `std::convert::Infallible` - For actors whose lifecycle methods never fail
- Custom error types - Domain-specific error handling

### Lifecycle Integration
Different actor types leverage lifecycle methods differently:
- `on_start`: Always required for initialization
- `on_idle`: Optional, called with each event of a stream registered with `subscribe_idle`; used for periodic and background work
- `on_stop`: Optional, used for cleanup when the actor shuts down

[Actor Lifecycle](core_concepts/actor_lifecycle.md) describes when each of them is called. This section covers these different actor patterns and when to use each approach.
