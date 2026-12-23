# rsActor Best Practices

This document outlines best practices for building robust and efficient actor-based applications with rsActor.

## Actor Design Principles

### 1. Keep Actors Focused and Single-Purpose

Each actor should have a clear, single responsibility. Avoid creating "god actors" that handle too many different concerns.

<!-- doctest
use rsactor::Actor;
use std::collections::HashMap;

// Stand-ins for the third-party types that the blocks name.
mod sqlx {
    pub struct Pool<T>(pub T);
    pub struct Postgres;
}
mod warp {
    pub struct Server;
}
mod serde_json {
    pub struct Value;
}
struct Logger;
struct MetricsCollector;
struct UserId(u64);
-->

```rust
// Good: Focused actor with single responsibility
#[derive(Actor)]
struct DatabaseConnection {
    pool: sqlx::Pool<sqlx::Postgres>,
}

// Bad: Actor trying to do everything
struct Application {
    db_pool: sqlx::Pool<sqlx::Postgres>,
    web_server: warp::Server,
    cache: HashMap<String, String>,
    logger: Logger,
    metrics: MetricsCollector,
}
```

### 2. Design Clear Message Protocols

Define clear, typed messages that express intent rather than implementation details.

```rust
// Good: Clear, intention-revealing messages
struct CreateUser { name: String, email: String }
struct GetUserById(UserId);
struct UpdateUserEmail { user_id: UserId, new_email: String }

// Bad: Generic, unclear messages
struct DatabaseQuery(String);
struct GenericCommand { action: String, data: serde_json::Value }
```

### 3. Use Appropriate Message Types

Choose between `tell` (fire-and-forget) and `ask` (request-reply) based on your needs:

<!-- doctest
use rsactor::{message_handlers, Actor, ActorRef};

struct UserId(u64);
struct User;
struct LogEvent(String);
struct UpdateCache {
    key: String,
    value: String,
}
struct GetUserById(UserId);
struct ValidateInput(String);

#[derive(Actor)]
struct MyActor;

#[message_handlers]
impl MyActor {
    #[handler]
    async fn handle_log_event(&mut self, _msg: LogEvent, _: &ActorRef<Self>) {}

    #[handler]
    async fn handle_update_cache(&mut self, _msg: UpdateCache, _: &ActorRef<Self>) {}

    #[handler]
    async fn handle_get_user(&mut self, _msg: GetUserById, _: &ActorRef<Self>) -> Option<User> {
        None
    }

    #[handler]
    async fn handle_validate(&mut self, _msg: ValidateInput, _: &ActorRef<Self>) -> bool {
        true
    }
}

async fn example(
    actor_ref: ActorRef<MyActor>,
    key: String,
    value: String,
    user_id: UserId,
    input: String,
) -> rsactor::Result<()> {
{block}
Ok(())
}
-->

```rust
// Use `tell` for notifications and commands that don't need responses
actor_ref.tell(LogEvent("User logged in".to_string())).await?;
actor_ref.tell(UpdateCache { key, value }).await?;

// Use `ask` when you need a response
let user = actor_ref.ask(GetUserById(user_id)).await?;
let result = actor_ref.ask(ValidateInput(input)).await?;
```

## Actor Lifecycle Management

### 1. Proper Resource Initialization in `on_start`

Use `on_start` for all resource initialization that might fail. When it returns `Err`, the actor does not start, and its `JoinHandle` resolves to `ActorResult::Failed` with `ActorFailure::OnStart`:

<!-- doctest
use rsactor::{Actor, ActorRef};

// A stand-in for the part of sqlx that the block uses.
mod sqlx {
    pub struct PgPool;
    impl PgPool {
        pub async fn connect(_url: &str) -> anyhow::Result<PgPool> {
            Ok(PgPool)
        }
    }
    pub struct Migrator;
    impl Migrator {
        pub async fn run(&self, _pool: &PgPool) -> anyhow::Result<()> {
            Ok(())
        }
    }
    macro_rules! migrate {
        ($directory:literal) => {
            sqlx::Migrator
        };
    }
    pub(crate) use migrate;
}

struct DatabaseConfig {
    database_url: String,
}
struct DatabaseActor {
    pool: sqlx::PgPool,
}
-->

```rust
impl Actor for DatabaseActor {
    type Args = DatabaseConfig;
    type Error = anyhow::Error;
    type IdleEvent = ();

    async fn on_start(config: Self::Args, _: &ActorRef<Self>) -> Result<Self, Self::Error> {
        // Initialize resources that might fail
        let pool = sqlx::PgPool::connect(&config.database_url).await?;

        // Run migrations or health checks
        sqlx::migrate!("./migrations").run(&pool).await?;

        Ok(DatabaseActor { pool })
    }
}
```

### 2. Implement Proper Cleanup in `on_stop`

Clean up resources in `on_stop`, especially when dealing with external systems. The hook runs after a graceful stop, after a `kill()`, and when the last `ActorRef` has been dropped. It does not run when `on_start` failed or when a handler panicked. After a panic the actor value is dropped, so cleanup that must happen then as well belongs in the actor's `Drop` impl. When `on_start` fails there is no actor value; what `on_start` had acquired until then is released by the `Drop` of those values.

<!-- doctest
use rsactor::{Actor, ActorRef, ActorWeak};

struct FileProcessor {
    temp_files: Vec<std::path::PathBuf>,
}

impl FileProcessor {
    async fn flush_pending_writes(&mut self) -> std::io::Result<()> {
        Ok(())
    }

    async fn close_file_handles(&mut self) -> std::io::Result<()> {
        Ok(())
    }

    async fn cleanup_temp_files(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
-->

```rust
impl Actor for FileProcessor {
    type Args = Self;
    type Error = std::io::Error;
    type IdleEvent = ();

    async fn on_start(args: Self::Args, _: &ActorRef<Self>) -> Result<Self, Self::Error> {
        Ok(args)
    }

    async fn on_stop(&mut self, _: &ActorWeak<Self>, killed: bool) -> Result<(), Self::Error> {
        if killed {
            // Minimal cleanup for forced termination
            self.temp_files.clear();
        } else {
            // Thorough cleanup for graceful shutdown
            self.flush_pending_writes().await?;
            self.close_file_handles().await?;
            self.cleanup_temp_files().await?;
        }
        Ok(())
    }
}
```

### 3. Use `on_idle` for Idle Processing

The `on_idle` method is an idle handler driven by `Stream`s registered via `ActorRef::subscribe_idle` (typically in `on_start`). The runtime polls the streams while the actor waits for messages, and calls `on_idle` once per yielded event. `on_idle` and the message handlers never run at the same time, and a message that is waiting is handled before an idle event that is waiting (with `tokio` older than 1.44 there is an exception, see [FAQ](FAQ.md) Q22). The idle channel is opt-in: spawn with `SpawnOptions::new().with_idle()`. Use it for background tasks such as periodic cleanup or health checks:

<!-- doctest
use futures::StreamExt;
use rsactor::{Actor, ActorRef, ActorWeak};
use std::time::Duration;
use tokio_stream::wrappers::IntervalStream;

struct MyActor {}

impl MyActor {
    async fn cleanup_expired_entries(&mut self) -> anyhow::Result<()> {
        Ok(())
    }

    async fn is_healthy(&self) -> anyhow::Result<bool> {
        Ok(true)
    }
}
-->

```rust
// An event type that distinguishes the different idle triggers.
#[derive(Debug, Clone, Copy)]
enum Tick {
    Cleanup,
    HealthCheck,
}

impl Actor for MyActor {
    type Args = ();
    type Error = anyhow::Error;
    type IdleEvent = Tick;

    async fn on_start(_args: Self::Args, actor_ref: &ActorRef<Self>) -> Result<Self, Self::Error> {
        // Register one stream per periodic concern; they are merged into on_idle.
        actor_ref.subscribe_idle(
            IntervalStream::new(tokio::time::interval(Duration::from_secs(60)))
                .map(|_| Tick::Cleanup),
        )?;
        actor_ref.subscribe_idle(
            IntervalStream::new(tokio::time::interval(Duration::from_secs(10)))
                .map(|_| Tick::HealthCheck),
        )?;
        Ok(Self { /* ... */ })
    }

    async fn on_idle(&mut self, event: Tick, actor_weak: &ActorWeak<Self>) -> Result<(), Self::Error> {
        match event {
            Tick::Cleanup => {
                self.cleanup_expired_entries().await?;
            }
            Tick::HealthCheck => {
                if !self.is_healthy().await? {
                    // Stop gracefully. The signal is sent from a task: with the
                    // actor's own mailbox full, a `stop()` awaited in this hook
                    // would wait for room that only the end of this hook can make.
                    if let Some(actor_ref) = actor_weak.upgrade() {
                        tokio::spawn(async move { actor_ref.stop().await });
                    }
                }
            }
        }
        Ok(())
    }
}
```

## Error Handling

### 1. Use Appropriate Error Types

Define meaningful error types for your actors. `Actor::Error` must implement `Send`, `Display` and `Debug`:

<!-- doctest-ignore: uses thiserror and sqlx, which the harness does not depend on, and shows only a part of the impl -->
```rust,ignore
#[derive(Debug, thiserror::Error)]
enum DatabaseError {
    #[error("Connection failed: {0}")]
    ConnectionFailed(#[from] sqlx::Error),
    #[error("User not found: {id}")]
    UserNotFound { id: UserId },
    #[error("Validation failed: {message}")]
    ValidationFailed { message: String },
}

impl Actor for DatabaseActor {
    type Error = DatabaseError;
    // ...
}
```

### 2. Handle Actor Failures Gracefully

Always check `ActorResult` when joining actor handles:

<!-- doctest
use rsactor::{spawn, spawn_with_mailbox_capacity, Actor, ActorFailure, ActorRef, ActorResult};

macro_rules! actor_without_args {
    ($name:ident) => {
        struct $name;

        impl Actor for $name {
            type Args = ();
            type Error = anyhow::Error;
            type IdleEvent = ();

            async fn on_start(_args: (), _: &ActorRef<Self>) -> Result<Self, Self::Error> {
                Ok($name)
            }
        }
    };
}
actor_without_args!(MyActor);
actor_without_args!(HighThroughputActor);
actor_without_args!(LowThroughputActor);

async fn example(args: ()) -> Result<(), Box<dyn std::error::Error>> {
{block}
Ok(())
}
-->

```rust
let (actor_ref, join_handle) = spawn::<MyActor>(args);

// ... use actor ...

actor_ref.stop().await;

match join_handle.await? {
    ActorResult::Completed { actor, killed } => {
        println!("Actor completed successfully");
        // Access final actor state if needed
    }
    ActorResult::Failed { failure, killed } => match failure {
        ActorFailure::OnStart { error } => {
            eprintln!("Actor failed to start: {}", error);
            // No actor state available
        }
        ActorFailure::OnIdle { actor, error } => {
            eprintln!("Actor failed during runtime: {}", error);
            // Actor state available for inspection/recovery
        }
        ActorFailure::OnStop { actor, error } => {
            eprintln!("Actor failed during cleanup: {}", error);
            // Actor state available
        }
        other => eprintln!("Actor failed in {}: {}", other.phase(), other.error()),
    },
}
```

## Performance Optimization

### 1. Choose Appropriate Mailbox Sizes

Consider your actor's message throughput when choosing mailbox capacity:

```rust
// For high-throughput actors
let (actor_ref, join_handle) = spawn_with_mailbox_capacity::<HighThroughputActor>(args, 10000);

// For low-throughput actors (default is usually fine)
let (actor_ref, join_handle) = spawn::<LowThroughputActor>(args);
```

### 2. Batch Operations When Possible

For actors that handle many small operations, consider batching:

<!-- doctest-ignore: uses the transaction API of sqlx, which the harness does not depend on -->
```rust,ignore
#[message_handlers]
impl DatabaseActor {
    #[handler]
    async fn handle_batch_insert(&mut self, msg: BatchInsert, _: &ActorRef<Self>) -> Result<(), DatabaseError> {
        // More efficient than individual inserts
        let mut tx = self.pool.begin().await?;
        for item in msg.items {
            sqlx::query("INSERT INTO items (data) VALUES (?)")
                .bind(&item.data)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }
}
```

### 3. Use Timeouts Appropriately

Set reasonable timeouts for operations that might hang:

<!-- doctest
use rsactor::{message_handlers, Actor, ActorRef};
use std::time::Duration;

struct SlowOperation;

#[derive(Actor)]
struct MyActor;

#[message_handlers]
impl MyActor {
    #[handler]
    async fn handle_slow_operation(&mut self, _: SlowOperation, _: &ActorRef<Self>) -> String {
        String::new()
    }
}

async fn example(actor_ref: ActorRef<MyActor>) -> Result<(), Box<dyn std::error::Error>> {
{block}
Ok(())
}
-->

```rust
// Use the built-in timeout methods: a timeout is reported as
// `Error::Timeout` and recorded as a dead letter
let result = actor_ref.ask_with_timeout(
    SlowOperation,
    Duration::from_secs(30)
).await?;

// An outer timeout cancels the `ask` instead: the caller gets tokio's
// `Elapsed`, and the timeout is not recorded as a dead letter
let result = tokio::time::timeout(
    Duration::from_secs(30),
    actor_ref.ask(SlowOperation)
).await??;
```

In both cases the handler is not interrupted. A message that has reached the mailbox is still handled, and only its reply is discarded.

## Testing Strategies

### 1. Test Individual Actors in Isolation

<!-- doctest
use rsactor::{message_handlers, spawn, Actor, ActorFailure, ActorRef, ActorResult};
use std::collections::HashMap;

struct Increment;
struct GetCount;
struct Query {
    sql: String,
}

#[derive(Actor)]
struct CounterActor {
    count: u32,
}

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

struct DatabaseConfig {
    database_url: String,
}

#[derive(Debug)]
struct DatabaseActor;

impl Actor for DatabaseActor {
    type Args = DatabaseConfig;
    type Error = anyhow::Error;
    type IdleEvent = ();

    async fn on_start(config: Self::Args, _: &ActorRef<Self>) -> Result<Self, Self::Error> {
        anyhow::bail!("cannot connect to {}", config.database_url)
    }
}
-->

```rust
#[tokio::test]
async fn test_counter_actor() {
    let (actor_ref, _join_handle) = spawn::<CounterActor>(CounterActor { count: 0 });

    // Test increment
    actor_ref.tell(Increment).await.unwrap();
    let count = actor_ref.ask(GetCount).await.unwrap();
    assert_eq!(count, 1);

    // Test multiple increments
    for _ in 0..5 {
        actor_ref.tell(Increment).await.unwrap();
    }
    let count = actor_ref.ask(GetCount).await.unwrap();
    assert_eq!(count, 6);

    actor_ref.stop().await;
}
```

### 2. Test Error Scenarios

```rust
#[tokio::test]
async fn test_actor_initialization_failure() {
    let invalid_config = DatabaseConfig {
        database_url: "invalid://url".to_string(),
    };

    let (_, join_handle) = spawn::<DatabaseActor>(invalid_config);

    match join_handle.await.unwrap() {
        ActorResult::Failed { failure: ActorFailure::OnStart { .. }, .. } => {
            // Expected failure
        }
        other => panic!("Expected initialization failure, got: {:?}", other),
    }
}
```

### 3. Use Mock Actors for Integration Tests

```rust
// Create a mock actor for testing
#[derive(Actor)]
struct MockDatabaseActor {
    responses: HashMap<String, String>,
}

#[message_handlers]
impl MockDatabaseActor {
    #[handler]
    async fn handle_query(&mut self, msg: Query, _: &ActorRef<Self>) -> Option<String> {
        self.responses.get(&msg.sql).cloned()
    }
}
```

## Monitoring and Observability

### 1. Install a Tracing Subscriber in Production

rsActor reports dead letters, handler errors and lifecycle failures through the `tracing` crate, whether or not a cargo feature is enabled. An application that installs no subscriber does not see them, unless it enables rsActor's `log` feature and installs a `log` logger. The `tracing` feature adds spans around the send methods and the actor's task, and one `DEBUG` event per handled message with its processing time:

```toml
[dependencies]
rsactor = { version = "0.18", features = ["tracing"] }
```

See the [tracing guide](tracing.md) for the spans and the events.

### 2. Implement Health Checks

<!-- doctest
use rsactor::{message_handlers, Actor, ActorRef, ActorWeak};

#[derive(Actor)]
struct MyActor;

impl MyActor {
    fn is_connected(&self) -> bool {
        true
    }

    fn queue_size(&self) -> usize {
        0
    }
}

struct MonitoredActor;
-->

```rust
struct HealthCheck;

#[message_handlers]
impl MyActor {
    #[handler]
    async fn handle_health_check(&mut self, _: HealthCheck, _: &ActorRef<Self>) -> bool {
        // Check if actor is healthy
        self.is_connected() && self.queue_size() < 1000
    }
}
```

### 3. Monitor Actor Lifecycle

```rust
impl Actor for MonitoredActor {
    type Args = Self;
    type Error = std::convert::Infallible;
    type IdleEvent = ();

    async fn on_start(args: Self::Args, actor_ref: &ActorRef<Self>) -> Result<Self, Self::Error> {
        tracing::info!("Actor {} starting", actor_ref.identity());
        // ... initialization ...
        Ok(args)
    }

    async fn on_stop(&mut self, actor_weak: &ActorWeak<Self>, killed: bool) -> Result<(), Self::Error> {
        tracing::warn!("Actor {} stopping (killed: {})", actor_weak.identity(), killed);
        Ok(())
    }
}
```

## Common Anti-Patterns to Avoid

### 1. Don't Share Mutable State Between Actors

<!-- doctest
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

struct MyActor {
    shared_data: Arc<Mutex<HashMap<String, String>>>,
}
-->

```rust
// Bad: Sharing mutable state
let shared_map = Arc::new(Mutex::new(HashMap::<String, String>::new()));
let actor1 = MyActor { shared_data: shared_map.clone() };
let actor2 = MyActor { shared_data: shared_map.clone() };
```

<!-- doctest
use rsactor::{spawn, Actor, ActorRef};

#[derive(Actor)]
struct DataActor;

impl DataActor {
    fn new() -> Self {
        DataActor
    }
}

struct MyActor {
    data_actor: ActorRef<DataActor>,
}

async fn example() {
{block}
}
-->

```rust
// Good: Let one actor own the state, others communicate via messages
let (data_actor_ref, _) = spawn::<DataActor>(DataActor::new());
let actor1 = MyActor { data_actor: data_actor_ref.clone() };
let actor2 = MyActor { data_actor: data_actor_ref.clone() };
```

### 2. Don't Block in Message Handlers

<!-- doctest
use rsactor::{message_handlers, Actor, ActorRef};
use std::time::Duration;

struct SlowOperation;
struct Request {
    data: String,
}
struct Response(u32);
struct Query;
struct Notify {
    data: String,
}

#[derive(Actor)]
struct OtherActor;

#[message_handlers]
impl OtherActor {
    #[handler]
    async fn handle_query(&mut self, _msg: Query, _: &ActorRef<Self>) -> u32 {
        0
    }

    #[handler]
    async fn handle_notify(&mut self, msg: Notify, _: &ActorRef<Self>) {
        let _ = msg.data;
    }
}

#[derive(Actor)]
struct MyActor {
    other_actor: ActorRef<OtherActor>,
}

#[message_handlers]
impl MyActor {
{block}
}
-->

```rust
// Bad: Blocking operations in handlers
#[handler]
async fn handle_slow_operation(&mut self, _: SlowOperation, _: &ActorRef<Self>) -> String {
    std::thread::sleep(Duration::from_secs(10)); // Blocks the entire actor!
    "done".to_string()
}
```

```rust
// Good: Use async operations or spawn_blocking
#[handler]
async fn handle_slow_operation(&mut self, _: SlowOperation, _: &ActorRef<Self>) -> String {
    tokio::task::spawn_blocking(|| {
        // CPU-intensive work here
        "done".to_string()
    }).await.unwrap()
}
```

### 3. Avoid Circular `ask` Dependencies

Circular `ask` calls between actors cause deadlocks. Use `tell` to break cycles:

```rust
// Bad: Bidirectional ask (deadlock if A and B ask each other simultaneously)
#[handler]
async fn handle_request(&mut self, _msg: Request, _: &ActorRef<Self>) -> rsactor::Result<Response> {
    let data = self.other_actor.ask(Query).await?;
    Ok(Response(data))
}
```

```rust
// Good: Use tell for one direction to break the cycle
#[handler]
async fn handle_request(&mut self, msg: Request, _: &ActorRef<Self>) -> rsactor::Result<()> {
    self.other_actor.tell(Notify { data: msg.data }).await?;
    Ok(())
}
```

Enable the `deadlock-detection` feature during development to catch these cycles automatically. See the [Deadlock Detection Guide](deadlock_detection.md) for details.

### 4. Don't Ignore Actor Termination

<!-- doctest
use rsactor::{spawn, Actor, ActorRef, ActorResult};

struct MyActor;

impl Actor for MyActor {
    type Args = ();
    type Error = anyhow::Error;
    type IdleEvent = ();

    async fn on_start(_args: (), _: &ActorRef<Self>) -> Result<Self, Self::Error> {
        Ok(MyActor)
    }
}

async fn example(args: ()) -> Result<(), Box<dyn std::error::Error>> {
{block}
Ok(())
}
-->

```rust
// Bad: Fire-and-forget actor creation
let (actor_ref, _) = spawn::<MyActor>(args); // join_handle ignored

// Good: Proper lifecycle management
let (actor_ref, join_handle) = spawn::<MyActor>(args);

// ... use actor ...

// Always handle termination
actor_ref.stop().await;
let result = join_handle.await?;
match result {
    ActorResult::Completed { .. } => println!("Actor completed successfully"),
    ActorResult::Failed { failure, .. } => eprintln!("Actor failed: {}", failure.error()),
}
```

By following these best practices, you'll build more robust, maintainable, and efficient actor-based applications with rsActor.
