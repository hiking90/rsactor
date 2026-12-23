# Timeouts

A send can wait for a long time: `tell` waits while the actor's mailbox is full, and `ask` also waits until the handler has replied. rsActor provides a variant of each that gives up after a time limit, so that a full mailbox or a slow handler does not hold the caller indefinitely.

## Overview

This page describes two methods of `ActorRef`:

- **`ask_with_timeout`**: Sends a message and waits for a reply within a specified timeout
- **`tell_with_timeout`**: Sends a fire-and-forget message with a timeout for the send operation

Both methods take a `std::time::Duration` and return `Err(Error::Timeout { .. })` if the operation exceeds it.

The other sends with a time limit report it the same way. The priority methods (`tell_priority`, `ask_priority`, `blocking_tell_priority`, `blocking_ask_priority`) always take a `Duration`, and `blocking_tell` and `blocking_ask` take an `Option<Duration>`; see [Blocking Task Actors](creating_actors/blocking_task_actors.md) for the last two.

## `ask_with_timeout`

The `ask_with_timeout` method is similar to the regular `ask` method, but allows you to specify a timeout for the entire request-response cycle: the wait for room in the mailbox, the wait in the queue, the handler, and the reply.

### Syntax

<!-- doctest-ignore: the signature of a method of ActorRef, not a complete item -->
```rust,ignore
pub async fn ask_with_timeout<M>(&self, msg: M, timeout: Duration) -> Result<T::Reply>
where
    T: Message<M>,
    M: Send + 'static,
    T::Reply: Send + 'static,
```

### Usage

```rust
use rsactor::{spawn, Actor, ActorRef, Message};
use std::time::Duration;
use anyhow::Result;

#[derive(Debug)]
struct MathActor;

impl Actor for MathActor {
    type Args = ();
    type Error = anyhow::Error;
    type IdleEvent = ();

    async fn on_start(_args: Self::Args, _ar: &ActorRef<Self>) -> Result<Self, Self::Error> {
        Ok(MathActor)
    }
}

struct MultiplyMsg(i32, i32);

impl Message<MultiplyMsg> for MathActor {
    type Reply = i32;

    async fn handle(&mut self, msg: MultiplyMsg, _ar: &ActorRef<Self>) -> Self::Reply {
        msg.0 * msg.1
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let (math_ref, _join_handle) = spawn::<MathActor>(());

    // Ask with timeout - will succeed if the actor responds within 1 second
    match math_ref.ask_with_timeout(MultiplyMsg(6, 7), Duration::from_secs(1)).await {
        Ok(product) => println!("Product: {}", product),
        Err(e) => println!("Failed to get product: {:?}", e),
    }

    Ok(())
}
```

### When `ask_with_timeout` Times Out

If the reply does not arrive within the specified timeout, the call returns `Error::Timeout`:

<!-- doctest
use rsactor::{message_handlers, Actor, ActorRef};
use std::time::Duration;

#[derive(Actor)]
struct MathActor;

struct MultiplyMsg(i32, i32);

#[message_handlers]
impl MathActor {
    #[handler]
    async fn handle_multiply(&mut self, msg: MultiplyMsg, _: &ActorRef<Self>) -> i32 {
        msg.0 * msg.1
    }
}

async fn example(math_ref: ActorRef<MathActor>) {
{block}
}
-->

```rust
// Times out if the reply takes longer than 10ms
match math_ref.ask_with_timeout(MultiplyMsg(1, 2), Duration::from_millis(10)).await {
    Ok(result) => println!("Result: {}", result),
    Err(rsactor::Error::Timeout { timeout, .. }) => {
        println!("No reply within {:?}", timeout);
    }
    Err(e) => println!("Other error: {}", e),
}
```

The timeout ends only the caller's wait. If it passes after the message has entered the mailbox, the actor still processes the message, and the reply is discarded. A timeout is therefore no proof that the handler did not run.

## `tell_with_timeout`

The `tell_with_timeout` method is similar to the regular `tell` method, but allows you to specify a timeout for the send operation itself. The handler is not covered: the call returns as soon as the message is in the mailbox.

### Syntax

<!-- doctest-ignore: the signature of a method of ActorRef, not a complete item -->
```rust,ignore
pub async fn tell_with_timeout<M>(&self, msg: M, timeout: Duration) -> Result<()>
where
    T: Message<M>,
    M: Send + 'static,
```

### Usage

<!-- doctest -->

```rust
use rsactor::{spawn, Actor, ActorRef, Message};
use std::time::Duration;
use anyhow::Result;

#[derive(Debug)]
struct EventActor;

impl Actor for EventActor {
    type Args = ();
    type Error = anyhow::Error;
    type IdleEvent = ();

    async fn on_start(_args: Self::Args, _ar: &ActorRef<Self>) -> Result<Self, Self::Error> {
        Ok(EventActor)
    }
}

struct EventMessage(String);

impl Message<EventMessage> for EventActor {
    type Reply = ();

    async fn handle(&mut self, msg: EventMessage, _ar: &ActorRef<Self>) -> Self::Reply {
        println!("EVENT: {}", msg.0);
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let (event_ref, _join_handle) = spawn::<EventActor>(());

    // Tell with timeout - will fail if the message can't be enqueued within 100ms
    match event_ref.tell_with_timeout(
        EventMessage("System started".to_string()),
        Duration::from_millis(100)
    ).await {
        Ok(()) => println!("Event message sent successfully"),
        Err(e) => println!("Failed to send event message: {:?}", e),
    }

    Ok(())
}
```

### When `tell_with_timeout` Times Out

`tell_with_timeout` waits only for room in the mailbox. It times out when the mailbox stays full for the whole timeout, and in no other case:

- With room in the mailbox, the call returns without waiting.
- A closed mailbox, which is what an actor that has stopped leaves behind, gives `Error::Send` and not a timeout.

After a timeout the message was not delivered, so sending it again cannot deliver it twice.

## Practical Example: Slow Actor with Timeouts

The following program sends a fast and a slow query with different timeouts:

```rust
use rsactor::{message_handlers, spawn, Actor, ActorRef};
use std::time::Duration;
use anyhow::Result;
use tracing::info;

// Define an actor that can process requests with varying response times
struct TimeoutDemoActor {
    name: String,
}

impl Actor for TimeoutDemoActor {
    type Args = String;
    type Error = anyhow::Error;
    type IdleEvent = ();

    async fn on_start(name: Self::Args, _ar: &ActorRef<Self>) -> Result<Self, Self::Error> {
        Ok(Self { name })
    }
}

struct FastQuery(String);
struct SlowQuery(String);

#[message_handlers]
impl TimeoutDemoActor {
    #[handler]
    async fn handle_fast_query(&mut self, msg: FastQuery, _: &ActorRef<Self>) -> String {
        // Fast response - completes immediately
        format!("{}: Fast response to: {}", self.name, msg.0)
    }

    #[handler]
    async fn handle_slow_query(&mut self, msg: SlowQuery, _: &ActorRef<Self>) -> String {
        // Slow response - takes 500ms to complete
        tokio::time::sleep(Duration::from_millis(500)).await;
        format!("{}: Slow response to: {}", self.name, msg.0)
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt::init();

    let (actor_ref, _join_handle) = spawn::<TimeoutDemoActor>("Demo".to_string());

    // Fast query with sufficient timeout - should succeed
    info!("=== Fast query with long timeout ===");
    match actor_ref.ask_with_timeout(
        FastQuery("What is your name?".to_string()),
        Duration::from_millis(100)
    ).await {
        Ok(response) => info!("Success: {}", response),
        Err(e) => info!("Failed: {}", e),
    }

    // Slow query with insufficient timeout - should fail
    info!("=== Slow query with short timeout ===");
    match actor_ref.ask_with_timeout(
        SlowQuery("Complex calculation".to_string()),
        Duration::from_millis(100)  // Less than 500ms needed
    ).await {
        Ok(response) => info!("Success: {}", response),
        Err(e) => info!("Failed: {}", e),
    }

    // Slow query with sufficient timeout - should succeed.
    // The handler of the query that timed out above is still running, so this
    // query waits for the rest of it (about 400ms) and then for its own 500ms.
    info!("=== Slow query with sufficient timeout ===");
    match actor_ref.ask_with_timeout(
        SlowQuery("Another calculation".to_string()),
        Duration::from_secs(2)
    ).await {
        Ok(response) => info!("Success: {}", response),
        Err(e) => info!("Failed: {}", e),
    }

    Ok(())
}
```

The third query shows what the second one left behind: its timeout did not cancel the handler, and the actor finishes that handler before it takes the next message.

## Best Practices

### 1. Choose Appropriate Timeout Values

- **Too short**: May cause unnecessary failures due to normal processing delays
- **Too long**: May not protect against truly unresponsive actors
- **Consider your use case**: Interactive UI vs batch processing will have different timeout requirements

The timeout of an `ask` also has to cover the messages queued ahead of it, because an actor handles one message at a time.

<!-- doctest
use std::time::Duration;
-->

```rust
// For interactive applications
let timeout = Duration::from_millis(100);

// For backend processing
let timeout = Duration::from_secs(30);
```

### 2. Handle Timeout Errors Gracefully

Match `Error::Timeout` to tell a timeout from the other errors:

<!-- doctest
use rsactor::{message_handlers, Actor, ActorRef};
use std::time::Duration;

#[derive(Actor)]
struct MathActor;

struct MultiplyMsg(i32, i32);

#[message_handlers]
impl MathActor {
    #[handler]
    async fn handle_multiply(&mut self, msg: MultiplyMsg, _: &ActorRef<Self>) -> i32 {
        msg.0 * msg.1
    }
}

fn handle_response(_response: i32) {}
fn use_fallback_value() {}

async fn example(
    actor_ref: ActorRef<MathActor>,
    msg: MultiplyMsg,
    timeout: Duration,
) -> rsactor::Result<()> {
{block}
Ok(())
}
-->

```rust
match actor_ref.ask_with_timeout(msg, timeout).await {
    Ok(response) => {
        // Process successful response
        handle_response(response);
    }
    Err(rsactor::Error::Timeout { .. }) => {
        // Handle timeout specifically
        tracing::warn!("Actor response timed out, using fallback");
        use_fallback_value();
    }
    Err(e) => {
        // Handle other errors
        tracing::error!("Actor communication failed: {}", e);
        return Err(e);
    }
}
```

### 3. Consider Retries with Backoff

A timed-out `ask_with_timeout` may already have been processed, and a retry then runs the handler a second time. Retry an `ask` only when handling the message twice does no harm. The following helper retries on `Error::Timeout` and returns every other result to the caller:

<!-- doctest -->

```rust
use rsactor::{Actor, ActorRef, Error, Message};
use std::time::Duration;
use tokio::time::sleep;

async fn ask_with_retries<T, M>(
    actor_ref: &ActorRef<T>,
    msg: M,
    timeout: Duration,
    max_attempts: u32,
) -> rsactor::Result<T::Reply>
where
    T: Actor + Message<M>,
    M: Send + Clone + 'static,
    T::Reply: Send + 'static,
{
    let mut attempt = 1;
    loop {
        match actor_ref.ask_with_timeout(msg.clone(), timeout).await {
            Err(e @ Error::Timeout { .. }) if attempt < max_attempts => {
                tracing::warn!("Attempt {} failed: {}", attempt, e);
                sleep(Duration::from_millis(100 * attempt as u64)).await;
                attempt += 1;
            }
            result => return result,
        }
    }
}
```

`Error::is_retryable()` is `true` for `Error::Timeout`, so it can replace the pattern above. For `tell_with_timeout` the same loop is safe with any message, because a timed-out `tell` was not delivered.

### 4. Use Timeouts for Health Checks

An `ask_with_timeout` with a message that the actor answers at once shows whether the actor gets to its mailbox within the time limit:

<!-- doctest
use rsactor::{message_handlers, Actor, ActorRef};
use std::time::Duration;

#[derive(Actor)]
struct ChildActor;

struct HealthCheck;

#[message_handlers]
impl ChildActor {
    #[handler]
    async fn handle_health_check(&mut self, _: HealthCheck, _: &ActorRef<Self>) {}
}

async fn restart_child_actor() -> anyhow::Result<()> {
    Ok(())
}

async fn example(child_ref: ActorRef<ChildActor>) -> anyhow::Result<()> {
{block}
Ok(())
}
-->

```rust
// Supervisor checking child actor health
match child_ref.ask_with_timeout(HealthCheck, Duration::from_secs(5)).await {
    Ok(_) => {
        // Child is responsive
    }
    Err(_) => {
        // No reply in time, or the child has stopped
        tracing::warn!("Child actor unresponsive, restarting...");
        restart_child_actor().await?;
    }
}
```

The check waits in the mailbox behind the messages already queued, so a long queue fails it as well as a handler that does not return. rsActor has no supervisor of its own: `restart_child_actor` stands for code of your application.

## Error Types

`Error::Timeout` carries three fields:

- `identity`: the `Identity` of the actor the message was sent to
- `timeout`: the `Duration` that was exceeded
- `operation`: an `Operation` naming the method family, for example `Operation::Ask` for `ask_with_timeout` and `Operation::Tell` for `tell_with_timeout`

The variant is `#[non_exhaustive]`, so a pattern that names its fields ends with `..`:

```rust
use rsactor::Error;

fn describe(error: &Error) -> String {
    match error {
        Error::Timeout { identity, timeout, operation, .. } => {
            format!("{operation} to {identity} gave up after {timeout:?}")
        }
        other => other.to_string(),
    }
}
```

Every send that times out is also recorded as a dead letter with the reason `Timeout`; see [Dead Letter Tracking](advanced/dead_letters.md).

## Requirements and Limits

- `ask_with_timeout` and `tell_with_timeout` use `tokio::time::timeout`. They panic when polled outside a Tokio runtime, or in a runtime built without a time driver (`enable_time()` or `enable_all()`). `tell` and `ask` work in both cases.
- Tokio's timer has a granularity of one millisecond, so a shorter timeout is not measured exactly.
- `ask_with_timeout` on the actor's own `ActorRef`, called from inside one of its handlers or lifecycle methods, keeps that actor from doing anything for the whole timeout: only the actor's loop could produce the reply, and that loop is waiting for the handler making the call. With the `deadlock-detection` feature the call panics instead.
