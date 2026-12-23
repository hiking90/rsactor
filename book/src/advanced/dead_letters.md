# Dead Letter Tracking

Dead letters are messages that could not be delivered to their intended recipients, and `ask` calls whose reply never reached the caller. rsActor records one as a structured `tracing` event when a send finds the channel closed, exceeds its own time limit, loses its reply channel, or is discarded at shutdown.

Not recorded are a send that the caller itself gives up, by dropping the future inside an outer `timeout` or `select!`, and a priority send to an actor that was spawned without the priority channel, which is a configuration error.

## When Dead Letters Occur

| Reason | Description | Example |
|--------|-------------|---------|
| `ActorStopped` | The channel the message was sent to is closed | Sending to a stopped actor; a priority message to an actor that is stopping gracefully |
| `Timeout` | A send with a time limit exceeded it: `tell_with_timeout`, `ask_with_timeout`, the `*_priority` methods, and the `blocking_*` methods called with `Some(timeout)` | `tell_with_timeout` expired on a full mailbox |
| `ReplyDropped` | The reply channel of an `ask` was dropped before a reply was sent | The handler panicked, or the actor stopped or was killed, before answering |
| `DiscardedAtShutdown` | A `tell` (or an `ask` whose caller already gave up) was accepted into the mailbox, but the actor terminated before processing it; a still-awaited `ask` is recorded as `ReplyDropped` instead | `tell` still queued when `kill()` runs |

A `Timeout` record means different things for the two families. The time limit of a `tell` covers only the wait for room in the mailbox, so the message was not delivered. The time limit of an `ask` covers the whole round trip, so the handler may have run and only the reply was late.

For a `tell` recorded as `DiscardedAtShutdown`, the sender got `Ok(())`: the dead letter is the only trace of the loss.

## Observability

Dead letters are always logged as structured `tracing::warn!` events with the target `rsactor::dead_letter`. The default formatter of `tracing-subscriber` prints each one as a single line (the timestamp is left out here):

```text
 WARN rsactor::dead_letter: Dead letter: message could not be delivered actor.id=42 actor.type_name="my_crate::MyActor" message.type_name="my_crate::PingMessage" dead_letter.reason=actor stopped dead_letter.operation="tell"
```

To see these logs, initialize a tracing subscriber that lets the `WARN` level through:

```rust
tracing_subscriber::fmt()
    .with_max_level(tracing::Level::WARN)
    .init();
```

The [Debugging Guide](../guides/debugging_guide.md) shows how to filter by target, for example to see only `rsactor::dead_letter`.

## Performance

The recording code is not on the path of a delivered message:

| Scenario | Overhead |
|----------|----------|
| Successful message delivery (hot path) | No recording code; each send checks once whether the queue is closed |
| Dead letter, no tracing subscriber | ~5-50 ns |
| Dead letter, subscriber active | ~1-10 μs |
| Dead letter, `log` feature, no `tracing` dispatcher ever set, a `log` logger installed | ~1-10 μs |

The function that records a dead letter is marked `#[cold]`, which tells the compiler that the call is rare.

## Testing with `test-utils`

Enable the `test-utils` feature to count dead letters in tests:

```toml
[dev-dependencies]
rsactor = { version = "0.18", features = ["test-utils"] }
```

<!-- doctest
use rsactor::{message_handlers, Actor, ActorRef};

#[derive(Actor)]
struct MyActor;

struct MyMessage;

#[message_handlers]
impl MyActor {
    #[handler]
    async fn handle_message(&mut self, _msg: MyMessage, _: &ActorRef<Self>) {}
}
-->

```rust
use rsactor::{dead_letter_count, reset_dead_letter_count, spawn};

#[tokio::test]
async fn test_dead_letters() {
    // The counter is process-global and `cargo test` runs tests in parallel:
    // serialize this test against every other test that records dead letters
    // (e.g. a shared `tokio::sync::Mutex`, or `serial_test`).
    reset_dead_letter_count();

    let (actor_ref, handle) = spawn::<MyActor>(MyActor);
    actor_ref.stop().await;
    handle.await.unwrap();

    // Sending to a stopped actor creates a dead letter
    let _ = actor_ref.tell(MyMessage).await;
    assert_eq!(dead_letter_count(), 1);
}
```

**Warning**: Never enable `test-utils` in production builds. It exposes internal metrics that could be misused.

## Error Integration

A send that records `ActorStopped`, `Timeout` or `ReplyDropped` also returns an error: `Error::Send`, `Error::Timeout` or `Error::Receive`.

<!-- doctest
use rsactor::{message_handlers, Actor, ActorRef};
use std::time::Duration;

#[derive(Actor)]
struct MyActor;

struct MyMessage;

#[message_handlers]
impl MyActor {
    #[handler]
    async fn handle_message(&mut self, _msg: MyMessage, _: &ActorRef<Self>) {}
}

async fn example(actor_ref: ActorRef<MyActor>, msg: MyMessage, timeout: Duration) {
{block}
}
-->

```rust
match actor_ref.tell_with_timeout(msg, timeout).await {
    Ok(()) => { /* accepted into the mailbox */ }
    Err(rsactor::Error::Send { .. }) => {
        // The mailbox is closed: recorded with the reason `ActorStopped`.
        // The error contains the actor identity and details.
    }
    Err(e @ rsactor::Error::Timeout { .. }) => {
        // The mailbox stayed full for `timeout`: recorded with the reason `Timeout`.
        if e.is_retryable() {
            // Retry logic
        }
    }
    Err(_) => {}
}
```
