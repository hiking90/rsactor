# Actor with Timeout

`examples/actor_with_timeout.rs` calls `ask_with_timeout` and `tell_with_timeout` on an actor whose handlers take different amounts of time. This page shows that actor, then scenarios and patterns built on it that are not part of the example file, and at the end what the example itself runs. The methods themselves are described in [Timeouts](../timeouts.md).

## Overview

A timeout bounds the caller's wait in these situations:

- **Slow handlers**, including handlers that wait for a network service or a database
- **A busy actor**, whose mailbox holds many messages ahead of the new one
- **A full mailbox**, which makes the send itself wait
- **Graceful degradation**, when the caller has a fallback for a late reply

## Key Methods

rsActor provides timeout-enabled communication methods:

<!-- doctest
use rsactor::{message_handlers, Actor, ActorRef};
use std::time::Duration;

#[derive(Actor)]
struct TimeoutDemoActor;

struct FastQuery(String);

#[message_handlers]
impl TimeoutDemoActor {
    #[handler]
    async fn handle_fast_query(&mut self, msg: FastQuery, _: &ActorRef<Self>) -> String {
        msg.0
    }
}

async fn example(actor_ref: ActorRef<TimeoutDemoActor>, query: FastQuery, event: FastQuery) {
{block}
}
-->

```rust
// Request with timeout - fails if no reply arrives within the duration
let reply = actor_ref.ask_with_timeout(query, Duration::from_secs(5)).await;

// Fire-and-forget with timeout - fails if the mailbox stays full for the duration
let sent = actor_ref.tell_with_timeout(event, Duration::from_millis(100)).await;
```

## Implementation

The actor of the example has three handlers: one that replies at once, one that takes 500 ms, and one whose delay comes with the message. The code below is that actor with shorter comments and log messages.

<!-- doctest -->

```rust
use anyhow::Result;
use rsactor::{message_handlers, Actor, ActorRef};
use std::time::Duration;
use tracing::{debug, info};

struct TimeoutDemoActor {
    name: String,
}

impl Actor for TimeoutDemoActor {
    type Args = String;
    type Error = anyhow::Error;
    type IdleEvent = ();

    async fn on_start(args: Self::Args, actor_ref: &ActorRef<Self>) -> Result<Self, Self::Error> {
        info!("{} actor (id: {}) started", args, actor_ref.identity());
        Ok(Self { name: args })
    }
}

// Fast response message
struct FastQuery(String);

// Slow response message (simulates long processing)
struct SlowQuery(String);

// Configurable delay message
struct ConfigurableQuery {
    question: String,
    delay_ms: u64,
}

#[message_handlers]
impl TimeoutDemoActor {
    #[handler]
    async fn handle_fast_query(&mut self, msg: FastQuery, _: &ActorRef<Self>) -> String {
        debug!("{} handling a FastQuery: {}", self.name, msg.0);
        // Immediate response
        format!("Fast response to: {}", msg.0)
    }

    #[handler]
    async fn handle_slow_query(&mut self, msg: SlowQuery, _: &ActorRef<Self>) -> String {
        debug!("{} handling a SlowQuery: {}", self.name, msg.0);

        // Simulate slow processing
        tokio::time::sleep(Duration::from_millis(500)).await;

        format!("Slow response to: {}", msg.0)
    }

    #[handler]
    async fn handle_configurable_query(
        &mut self,
        msg: ConfigurableQuery,
        _: &ActorRef<Self>,
    ) -> String {
        debug!("{} handling ConfigurableQuery with {}ms delay", self.name, msg.delay_ms);

        // Configurable delay
        tokio::time::sleep(Duration::from_millis(msg.delay_ms)).await;

        format!("Response after {}ms to: {}", msg.delay_ms, msg.question)
    }
}
```

## Timeout Scenarios

The snippets below use an `ActorRef<TimeoutDemoActor>` named `actor_ref`. Each outcome in a comment assumes that the actor is idle when the snippet starts: a handler that is still running for an earlier query, one that timed out included, is finished first.

### 1. **Successful Fast Operation**

<!-- doctest
use anyhow::Result;
use rsactor::{message_handlers, Actor, ActorRef, Message};
use std::time::Duration;

struct TimeoutDemoActor;

impl Actor for TimeoutDemoActor {
    type Args = ();
    type Error = anyhow::Error;
    type IdleEvent = ();

    async fn on_start(_: Self::Args, _: &ActorRef<Self>) -> Result<Self, Self::Error> {
        Ok(Self)
    }
}

struct FastQuery(String);
struct SlowQuery(String);
struct ConfigurableQuery {
    question: String,
    delay_ms: u64,
}

#[message_handlers]
impl TimeoutDemoActor {
    #[handler]
    async fn handle_fast_query(&mut self, msg: FastQuery, _: &ActorRef<Self>) -> String {
        msg.0
    }

    #[handler]
    async fn handle_slow_query(&mut self, msg: SlowQuery, _: &ActorRef<Self>) -> String {
        tokio::time::sleep(Duration::from_millis(500)).await;
        msg.0
    }

    #[handler]
    async fn handle_configurable_query(
        &mut self,
        msg: ConfigurableQuery,
        _: &ActorRef<Self>,
    ) -> String {
        tokio::time::sleep(Duration::from_millis(msg.delay_ms)).await;
        msg.question
    }
}

async fn example(
    actor_ref: ActorRef<TimeoutDemoActor>,
    message: FastQuery,
    timeout: Duration,
) -> Result<()> {
{block}
Ok(())
}
-->

```rust
// This should succeed quickly
let fast_result = actor_ref
    .ask_with_timeout(FastQuery("Quick question".to_string()), Duration::from_secs(1))
    .await;

match fast_result {
    Ok(response) => println!("Fast query succeeded: {}", response),
    Err(e) => println!("Fast query failed: {}", e),
}
```

### 2. **Timeout on Slow Operation**

```rust
// This times out: SlowQuery takes 500ms and the caller waits 100ms
let slow_result = actor_ref
    .ask_with_timeout(SlowQuery("Slow question".to_string()), Duration::from_millis(100))
    .await;

match slow_result {
    Ok(response) => println!("Slow query succeeded: {}", response),
    Err(e) => println!("Slow query timed out: {}", e), // This will be printed
}
```

The timeout ends the caller's wait and nothing else. The actor still runs `handle_slow_query` to its end, and the next message waits for it.

### 3. **Configurable Timeout Testing**

```rust
async fn test_configurable_timeouts(actor_ref: &ActorRef<TimeoutDemoActor>) -> Result<()> {
    let test_cases = vec![
        (100, 500),  // 100ms delay, 500ms timeout - should succeed
        (800, 500),  // 800ms delay, 500ms timeout - should timeout
        (200, 1000), // 200ms delay, 1000ms timeout - should succeed
    ];

    for (delay_ms, timeout_ms) in test_cases {
        let query = ConfigurableQuery {
            question: format!("Test with {}ms delay", delay_ms),
            delay_ms,
        };

        let result = actor_ref
            .ask_with_timeout(query, Duration::from_millis(timeout_ms))
            .await;

        match result {
            Ok(response) => {
                println!("✅ Success ({}ms delay, {}ms timeout): {}",
                        delay_ms, timeout_ms, response);
            }
            Err(e) => {
                println!("❌ Timeout ({}ms delay, {}ms timeout): {}",
                        delay_ms, timeout_ms, e);
            }
        }
    }

    Ok(())
}
```

The third case waits longer than its own 200 ms. The second query timed out after 500 ms while its handler still had 300 ms to run, and the third query is handled only after that: about 500 ms in all, which its 1000 ms timeout covers.

## Error Handling Patterns

### 1. **Timeout vs Other Errors**

```rust
match actor_ref.ask_with_timeout(message, timeout).await {
    Ok(response) => {
        // Handle successful response
        println!("Received: {}", response);
    }
    Err(rsactor::Error::Timeout { identity, timeout, .. }) => {
        // Handle timeout specifically
        println!("Actor {} timed out after {:?}", identity, timeout);
        // Could implement retry logic, fallback, or circuit breaker
    }
    Err(other_error) => {
        // Handle other errors (the actor has stopped, the handler panicked, etc.)
        println!("Communication error: {}", other_error);
    }
}
```

### 2. **Retry with Exponential Backoff**

A query that timed out may still be handled, so a retry can run the handler twice. Use this pattern only for messages for which that does no harm.

```rust
async fn retry_with_backoff<T>(
    actor_ref: &ActorRef<TimeoutDemoActor>,
    message: T,
    max_retries: usize,
) -> Result<String>
where
    T: Clone + Send + 'static,
    TimeoutDemoActor: Message<T, Reply = String>,
{
    let mut delay = Duration::from_millis(100);

    for attempt in 0..max_retries {
        match actor_ref.ask_with_timeout(message.clone(), delay * 2).await {
            Ok(response) => return Ok(response),
            Err(rsactor::Error::Timeout { .. }) if attempt < max_retries - 1 => {
                println!("Attempt {} timed out, retrying...", attempt + 1);
                tokio::time::sleep(delay).await;
                delay *= 2; // Exponential backoff
            }
            Err(e) => return Err(e.into()),
        }
    }

    // Reached only with `max_retries == 0`: the last attempt returns above.
    anyhow::bail!("no attempt was made: max_retries is 0")
}
```

### 3. **Circuit Breaker Pattern**

A circuit breaker stops sending for a while after several failures in a row. It is plain state of the caller: ask `should_attempt()` before a send, and report the outcome with `on_success()` or `on_failure()`.

```rust
struct CircuitBreaker {
    failure_count: usize,
    failure_threshold: usize,
    last_failure: Option<std::time::Instant>,
    reset_timeout: Duration,
}

impl CircuitBreaker {
    fn new(failure_threshold: usize, reset_timeout: Duration) -> Self {
        Self {
            failure_count: 0,
            failure_threshold,
            last_failure: None,
            reset_timeout,
        }
    }

    fn should_attempt(&self) -> bool {
        if self.failure_count < self.failure_threshold {
            return true;
        }

        if let Some(last_failure) = self.last_failure {
            last_failure.elapsed() > self.reset_timeout
        } else {
            true
        }
    }

    fn on_success(&mut self) {
        self.failure_count = 0;
        self.last_failure = None;
    }

    fn on_failure(&mut self) {
        self.failure_count += 1;
        self.last_failure = Some(std::time::Instant::now());
    }
}
```

## Best Practices

### 1. **Choose Appropriate Timeouts**

- Start from the time the handler needs, and add the wait behind the messages queued ahead of the new one: an actor handles one message at a time.
- Measure instead of guessing. With the `metrics` feature, rsActor reports the average and the maximum processing time of an actor's messages; see [Metrics](../guides/metrics.md).

### 2. **Graceful Degradation**

<!-- doctest
use rsactor::{message_handlers, Actor, ActorRef};
use std::time::Duration;

#[derive(Actor)]
struct UserActor;

struct GetUser(u64);

struct UserData {
    user_id: u64,
}

impl UserData {
    fn default_for_user(user_id: u64) -> Self {
        UserData { user_id }
    }
}

#[message_handlers]
impl UserActor {
    #[handler]
    async fn handle_get_user(&mut self, msg: GetUser, _: &ActorRef<Self>) -> UserData {
        UserData { user_id: msg.0 }
    }
}
-->

```rust
async fn get_user_data_with_fallback(
    actor_ref: &ActorRef<UserActor>,
    user_id: u64,
) -> UserData {
    match actor_ref
        .ask_with_timeout(GetUser(user_id), Duration::from_secs(2))
        .await
    {
        Ok(user_data) => user_data,
        Err(_) => {
            // Return cached or default data
            UserData::default_for_user(user_id)
        }
    }
}
```

### 3. **Monitoring**

The following wrapper measures each request and logs how it ended:

<!-- doctest -->

```rust
use rsactor::{Actor, ActorRef, Error, Message};
use std::time::{Duration, Instant};

async fn monitored_ask<T, M>(
    actor_ref: &ActorRef<T>,
    message: M,
    timeout: Duration,
    operation_name: &str,
) -> rsactor::Result<T::Reply>
where
    T: Actor + Message<M>,
    M: Send + 'static,
    T::Reply: Send + 'static,
{
    let start = Instant::now();

    let result = actor_ref.ask_with_timeout(message, timeout).await;

    let elapsed = start.elapsed();
    let status = match &result {
        Ok(_) => "success",
        Err(Error::Timeout { .. }) => "timeout",
        Err(_) => "error",
    };
    tracing::info!(operation = operation_name, status, ?elapsed, "actor request finished");

    result
}
```

To feed a metrics library, record `elapsed` and `status` at the place of the log line.

## Running the Example

```bash
cargo run --example actor_with_timeout
```

The example runs five groups of calls and logs the outcome of each:

- a `FastQuery` with a 100 ms timeout, which succeeds
- a `SlowQuery` with a 100 ms timeout, which times out
- a `SlowQuery` with a 1000 ms timeout, which succeeds
- four `ConfigurableQuery` calls with different delays and timeouts
- two `tell_with_timeout` calls

It then stops the actor and logs the `ActorResult`.

## When to Use Timeouts

- **User-facing operations** that need responsive feedback
- **Handlers that depend on other services**, which might become unavailable
- **Resource-intensive operations** that could hang
- **Any operation** where infinite waiting is unacceptable
