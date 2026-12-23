# Tracing Support in rsActor

rsActor logs through the [`tracing`](https://crates.io/crates/tracing) crate, which is one of its required dependencies. The log events — lifecycle steps and errors, the steps of a send, dead letters, handler errors — are emitted whether or not a cargo feature is enabled; a subscriber is all it takes to see them.

The optional `tracing` **feature** is narrower than the crate of the same name. It adds spans around most of the send methods and the actor's own task, and one `DEBUG` event per handled message with its processing time.

## Enabling the Spans

Add the feature to your `Cargo.toml`:

```toml
[dependencies]
rsactor = { version = "0.18", features = ["tracing"] }
tracing = "0.1"
tracing-subscriber = "0.3"  # For setting up a subscriber
```

Without `features = ["tracing"]` the same subscriber still prints rsActor's events, without the spans.

## Setting Up a Subscriber

Initialize a tracing subscriber in your application:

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

Most of rsActor's events are at `DEBUG`. A subscriber limited to `INFO` shows the `INFO` events of `stop()` and `kill()`, the `WARN` events (dead letters, the failure that a send method logs next to its dead letter, a `stop()` or `kill()` whose signal could not be queued, a priority or idle call on an actor without that channel) and the errors (`ERROR`).

## What the Feature Adds

### Spans of the Send Methods

Each of these methods runs inside a span of the calling task. The level is `DEBUG`.

| Span | Method | Fields |
|------|--------|--------|
| `actor_tell` | `tell` | `actor_id`, `message_type` |
| `actor_ask` | `ask` | `actor_id`, `message_type`, `reply_type` |
| `actor_tell_with_timeout` | `tell_with_timeout` | `actor_id`, `message_type`, `timeout_ms` |
| `actor_ask_with_timeout` | `ask_with_timeout` | `actor_id`, `message_type`, `reply_type`, `timeout_ms` |
| `actor_tell_priority` | `tell_priority` | `actor_id`, `message_type`, `timeout_ms` |
| `actor_ask_priority` | `ask_priority` | `actor_id`, `message_type`, `reply_type`, `timeout_ms` |
| `actor_blocking_tell` | `blocking_tell` | `actor_id`, `message_type`, `timeout_ms` when a timeout was given |
| `actor_blocking_ask` | `blocking_ask` | `actor_id`, `message_type`, `reply_type`, `timeout_ms` when a timeout was given |
| `actor_ask_join` | `ask_join` | `actor_id`, `message_type`, `result_type` |

- `actor_id` is the actor's `Identity`, printed as `type name(#id)`.
- `message_type`, `reply_type` and `result_type` are full type paths, such as `my_app::Ping` and `alloc::string::String`.
- A method that takes a `timeout` argument also records the argument itself as the field `timeout`, in its `Debug` form: `150ms`, and `Some(5s)` or `None` for the blocking methods.
- `blocking_tell_priority` and `blocking_ask_priority` have no span.

### Spans of the Control Methods

| Span | Method | Level | Fields |
|------|--------|-------|--------|
| `actor_stop` | `stop` | `INFO` | none; the event `Actor stop signal sent successfully` carries `actor_id` |
| `actor_kill` | `kill` | `INFO` | none; the event `Killing actor` carries `actor_id` |

Both spans cover the sending of the signal only. `stop()` and `kill()` return once the signal is queued; the termination itself is logged by the actor's task.

### Spans of the Actor's Task

| Span | Covers | Fields |
|------|--------|--------|
| `actor_lifecycle` | The actor's task, from `on_start` to its end | `actor_id`, `actor_type` |
| `actor_on_start` | The `on_start` call | |
| `actor_process_message` | One handler call for a message of the regular mailbox | |
| `actor_process_priority_message` | One handler call for a message of the priority channel | |
| `actor_drain_priority_message` | One handler call for a priority message that was already queued when a graceful stop began | |
| `actor_on_idle` | One `on_idle` call | |
| `actor_on_stop` | The `on_stop` call | `killed` |

All of them are at `DEBUG`, and the last six are opened inside `actor_lifecycle`.

### Processing Time

After each handler call the actor's task emits one `DEBUG` event with the time the call took. Its text names the span of the call:

```text
Actor my_app::MyActor(#1) processed actor_process_message in 31.75µs
```

## Events Emitted Without the Feature

These events do not depend on the feature. With it they appear inside the spans above.

### Sending

`tell`, `ask`, their `_with_timeout` forms, `tell_priority`, `blocking_tell`, `blocking_ask` and `ask_join` log their steps at `DEBUG`: `Sending ask message and waiting for reply`, `Ask reply received successfully`, `Sending tell message (fire-and-forget)`, `Tell message sent successfully`, and the like. `ask_priority` and `blocking_ask_priority` log no step, and `blocking_tell_priority` logs `Blocking priority tell message sent successfully` only when it had to wait for the slot. Most of the methods also log a `WARN` of their own when the send fails, next to the dead letter.

### Actor Lifecycle

- **Start**: `on_start completed successfully.` and `runtime starting - entering main processing loop.` at `DEBUG`; a failing `on_start` is logged at `ERROR`.
- **Termination**: one `DEBUG` event names the cause:
  - `Actor termination via kill() method` — a `kill()` call
  - `Actor termination: explicit graceful stop` — a `stop()` call
  - `Actor termination due to all actor_ref instances being dropped` or `Actor termination: all strong refs dropped` — the last `ActorRef` was dropped
- **End**: `lifecycle completed - exiting runtime loop.` at `DEBUG`.
- **Hook errors**: an `Err` from `on_idle` or `on_stop` is logged at `ERROR`.

### Control Methods

`stop()` logs `Actor stop signal sent successfully` at `INFO`, or a `WARN` instead when the signal could not be queued. `kill()` always logs `Killing actor` at `INFO` first; a second event follows, `Kill signal enqueued; …` at `INFO`, or a `WARN` when the signal could not be queued. A signal that could not be queued means that the actor is already stopping or has stopped.

### Failures

- **Dead letters**: a message that could not be delivered is logged at `WARN` as `Dead letter: message could not be delivered`, with the fields `actor.id`, `actor.type_name`, `message.type_name`, `dead_letter.reason` and `dead_letter.operation`. See [Dead Letter Tracking](debugging_guide.md#dead-letter-tracking).
- **Handler errors**: when a `#[handler]` method that returns `Result` is reached through `tell` and returns `Err`, the error is logged at `ERROR` as `handler returned error: …`. See [Tell Error Logging](tell_error_logging.md).
- **Replies nobody waits for**: when the caller of an `ask` has stopped waiting, for example after `ask_with_timeout` elapsed, the handler still runs to its end and the actor logs `Reply not delivered - receiver no longer waiting` at `DEBUG`.

## Example Trace Output

The lines below are from `cargo run --example tracing_demo --features tracing`. The timestamp at the start of each line is left out, and the durations differ between runs.

An `ask`, and the processing time that the actor's task reports for it:

```text
DEBUG actor_ask{actor_id=tracing_demo::TracingDemoActor(#1) message_type=tracing_demo::Echo reply_type=alloc::string::String}: Sending ask message and waiting for reply
DEBUG actor_ask{actor_id=tracing_demo::TracingDemoActor(#1) message_type=tracing_demo::Echo reply_type=alloc::string::String}: Ask reply received successfully
DEBUG actor_lifecycle{actor_id=tracing_demo::TracingDemoActor(#1) actor_type=tracing_demo::TracingDemoActor}: Actor tracing_demo::TracingDemoActor(#1) processed actor_process_message in 31.75µs
```

An `ask_with_timeout` of 150 ms to a handler that takes 200 ms. The span shows a `timeout` field next to `timeout_ms` because the method's `timeout` argument is recorded as well:

```text
DEBUG actor_ask_with_timeout{timeout=150ms actor_id=tracing_demo::TracingDemoActor(#1) message_type=tracing_demo::SlowOperation reply_type=alloc::string::String timeout_ms=150}: Sending ask message with timeout timeout_ms=150
DEBUG actor_ask_with_timeout{timeout=150ms actor_id=tracing_demo::TracingDemoActor(#1) message_type=tracing_demo::SlowOperation reply_type=alloc::string::String timeout_ms=150}: Sending ask message and waiting for reply
 WARN actor_ask_with_timeout{timeout=150ms actor_id=tracing_demo::TracingDemoActor(#1) message_type=tracing_demo::SlowOperation reply_type=alloc::string::String timeout_ms=150}: Dead letter: message could not be delivered actor.id=1 actor.type_name="tracing_demo::TracingDemoActor" message.type_name="tracing_demo::SlowOperation" dead_letter.reason=timeout dead_letter.operation="ask"
```

The handler of that message finishes 50 ms later, inside its own span of the actor's task:

```text
DEBUG actor_lifecycle{actor_id=tracing_demo::TracingDemoActor(#1) actor_type=tracing_demo::TracingDemoActor}:actor_process_message: Reply not delivered - receiver no longer waiting actor=tracing_demo::TracingDemoActor(#1) message_type=tracing_demo::SlowOperation
DEBUG actor_lifecycle{actor_id=tracing_demo::TracingDemoActor(#1) actor_type=tracing_demo::TracingDemoActor}: Actor tracing_demo::TracingDemoActor(#1) processed actor_process_message in 205.6925ms
```

A graceful stop. The example does not await the actor's `JoinHandle`, so the two `actor_lifecycle` lines appear only when the actor's task runs before `main` returns:

```text
 INFO actor_stop: Actor stop signal sent successfully actor_id=tracing_demo::TracingDemoActor(#1)
DEBUG actor_lifecycle{actor_id=tracing_demo::TracingDemoActor(#1) actor_type=tracing_demo::TracingDemoActor}: Actor termination: explicit graceful stop
DEBUG actor_lifecycle{actor_id=tracing_demo::TracingDemoActor(#1) actor_type=tracing_demo::TracingDemoActor}: Actor tracing_demo::TracingDemoActor(#1) lifecycle completed - exiting runtime loop.
```

The same `ask` without the feature:

```text
DEBUG Sending ask message and waiting for reply
DEBUG Ask reply received successfully
```

## Performance Impact

- **Conditional compilation**: The spans and the per-message timing are compiled only with the `tracing` feature
- **Always compiled**: The log events (`debug!`, `info!`, `warn!`, `error!`) do not depend on the feature; each one checks whether a subscriber is interested in it

## Integration with Observability

rsActor only emits spans and events. Where they go is decided by the subscriber, so the layers of the `tracing` ecosystem apply as they do to any other crate: an OpenTelemetry layer for systems such as Jaeger, or a JSON formatter for log aggregation.

## Example Usage

See the following examples for complete tracing demonstrations:

```bash
# Comprehensive tracing demonstration
cargo run --example tracing_demo --features tracing

# Actor lifecycle and weak references
cargo run --example weak_reference_demo --features tracing

# Explicit kill scenario tracing
cargo run --example kill_demo --features tracing

# Run without the feature to see the difference
cargo run --example tracing_demo
```

### Basic Setup Example

```rust
use rsactor::{Actor, ActorRef, message_handlers, spawn};

#[derive(Actor)]
struct MyActor {
    counter: u64,
}

struct Increment;
struct GetCounter;

#[message_handlers]
impl MyActor {
    #[handler]
    async fn handle_increment(&mut self, _msg: Increment, _: &ActorRef<Self>) -> u64 {
        self.counter += 1;
        self.counter
    }

    #[handler]
    async fn handle_get_counter(&mut self, _msg: GetCounter, _: &ActorRef<Self>) -> u64 {
        self.counter
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // The subscriber prints rsActor's events with or without the `tracing`
    // feature of rsactor; the feature adds the spans around them.
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_target(false)
        .init();

    let actor = MyActor { counter: 0 };
    let (actor_ref, handle) = spawn::<MyActor>(actor);

    // Logged as two DEBUG events, inside an `actor_ask` span with the feature
    let count = actor_ref.ask(Increment).await?;
    println!("Count: {}", count);

    let count = actor_ref.ask(GetCounter).await?;
    println!("Count: {}", count);

    // `stop()` returns when the signal is queued; the handle resolves when
    // the actor has stopped.
    actor_ref.stop().await;
    handle.await?;
    Ok(())
}
```

## Span Hierarchy

A send span belongs to the task that calls the method. The handler runs in the actor's task, so its span is a child of `actor_lifecycle`, not of the sender's span:

```text
calling task                        actor's task

actor_ask / actor_tell / ...        actor_lifecycle
actor_stop / actor_kill             ├── actor_on_start
                                    ├── actor_process_message
                                    ├── actor_process_priority_message
                                    ├── actor_on_idle
                                    ├── actor_drain_priority_message
                                    └── actor_on_stop
```

Both sides carry the same `actor_id`. The spans of the actor's task do not record the message type. Three kinds of event inside them name it: `Reply not delivered` and `handler returned error` in the field `message_type`, and the dead letters of messages discarded at shutdown in the field `message.type_name`.
