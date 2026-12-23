# Error Handling

Robust error handling is essential in any concurrent system. rsActor reports an error at the place where it can be acted on: to the caller of a send, in the result of the actor's task, or in the log.

## Error Categories

Errors in rsActor fall into these categories:

1. **Actor Lifecycle Errors**: An `Err` returned by `on_start`, `on_idle` or `on_stop` (your `Actor::Error` type). It ends the actor and is reported in its [`ActorResult`](error_handling/actor_result.md).
2. **Communication Errors**: A send that failed (`rsactor::Error`). The caller of `tell`, `ask` or one of their variants receives it.
3. **Message Handling Errors**: An `Err` that a handler returns as its reply (your reply type). The actor keeps running.
4. **Panics**: A panic in a handler or a lifecycle method ends the actor's task, and its `JoinHandle` resolves to `Err(JoinError)`.

## rsactor::Error

The framework's built-in error type for communication failures:

| Variant | Returned when | Retryable? |
|---------|---------------|------------|
| `Error::Send` | The channel to the actor is closed: the actor has stopped or is stopping | No |
| `Error::ChannelFull` | A bounded channel has no room at the moment. `subscribe_idle` reports it when too many streams are waiting to be installed | Yes |
| `Error::Receive` | The actor dropped an `ask` without answering it: its handler panicked, or the actor ended first | No |
| `Error::Timeout` | The time limit of a `*_with_timeout`, `*_priority` or `blocking_*` call passed | Yes |
| `Error::Downcast` | The reply did not have the type the caller expected | No |
| `Error::MailboxCapacity` | `set_default_mailbox_capacity` was given 0 or a value above Tokio's limit, or a default had already been set by an earlier call | No |
| `Error::Join` | The task whose `JoinHandle` a handler returned to `ask_join` panicked or was cancelled | No |
| `Error::PriorityChannelNotEnabled` | A priority send went to an actor that was spawned without `SpawnOptions::with_priority()` | No |
| `Error::IdleChannelNotEnabled` | `subscribe_idle` was called on an actor that was spawned without `SpawnOptions::with_idle()` | No |

The last column is what `Error::is_retryable()` returns. `tell` and `ask` wait while the mailbox is full, so a full mailbox is not an error for them.

`Error` and each of its variants are `#[non_exhaustive]`. A `match` on an `Error` needs a `_` arm, and a pattern for a variant ends with `..`, as in `Error::Timeout { timeout, .. }`.

### Error Utilities

<!-- doctest
use rsactor::{message_handlers, Actor, ActorRef};
use std::time::Duration;

#[derive(Actor)]
struct MyActor;
struct Work;

#[message_handlers]
impl MyActor {
    #[handler]
    async fn handle_work(&mut self, _msg: Work, _: &ActorRef<Self>) {}
}

async fn example(actor_ref: ActorRef<MyActor>) {
{block}
}
-->

```rust
match actor_ref.tell_with_timeout(Work, Duration::from_millis(100)).await {
    Ok(()) => { /* queued */ }
    Err(e) => {
        // Check if retrying might help
        if e.is_retryable() {
            // `Timeout` and `ChannelFull` are retryable
        }

        // Get actionable debugging suggestions
        for tip in e.debugging_tips() {
            println!("  - {}", tip);
        }
    }
}
```

## Custom Actor Errors

Define your own error type for lifecycle methods. Any type that implements `Send + Display + Debug` works; `std::error::Error` is not required, so a `String` works as well:

<!-- doctest -->

```rust
use rsactor::{Actor, ActorRef};
use std::fmt;

#[derive(Debug)]
enum MyActorError {
    Config(String),
    NetworkTimeout,
}

impl fmt::Display for MyActorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MyActorError::Config(reason) => write!(f, "invalid configuration: {reason}"),
            MyActorError::NetworkTimeout => f.write_str("network timeout"),
        }
    }
}

struct MyActor;

impl Actor for MyActor {
    type Args = String;
    type Error = MyActorError;
    type IdleEvent = ();

    async fn on_start(config: Self::Args, _: &ActorRef<Self>) -> Result<Self, Self::Error> {
        if config.is_empty() {
            return Err(MyActorError::Config("the configuration is empty".into()));
        }
        Ok(MyActor)
    }
}
```

A derive such as `thiserror::Error` writes the `Display` implementation for you.

## on_tell_result Hook

Nobody receives the value that a handler returns for a `tell`. The `Message` trait has a hook for it: after the handler of a `tell` has returned, the runtime calls `on_tell_result` with the reply. It is not called for an `ask`, and its default implementation does nothing.

`#[handler]` generates an `on_tell_result` when the return type of the method is written as a `Result`. The generated function logs an `Err` at `ERROR` level through `tracing`:

<!-- doctest
use rsactor::{message_handlers, Actor, ActorRef, Message};

#[derive(Actor)]
struct MyActor;
struct Command;
struct Probe;

#[derive(Debug)]
struct CommandError;

impl std::fmt::Display for CommandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("command failed")
    }
}

impl MyActor {
    fn execute(&mut self, _msg: Command) -> Result<(), CommandError> {
        Ok(())
    }
}
-->

```rust
#[message_handlers]
impl MyActor {
    // The return type is a `Result`: an `Err` returned for a `tell` is logged.
    #[handler]
    async fn handle_command(&mut self, msg: Command, _: &ActorRef<Self>) -> Result<(), CommandError> {
        self.execute(msg)
    }

    // `no_log` keeps the default `on_tell_result`, which does nothing.
    #[handler(no_log)]
    async fn handle_probe(&mut self, _msg: Probe, _: &ActorRef<Self>) -> Result<(), CommandError> {
        Err(CommandError)
    }
}
```

When implementing `Message<T>` manually, override `on_tell_result`:

```rust
impl Message<Command> for MyActor {
    type Reply = Result<(), CommandError>;

    async fn handle(&mut self, msg: Command, _: &ActorRef<Self>) -> Self::Reply {
        self.execute(msg)
    }

    fn on_tell_result(result: &Self::Reply, _actor_ref: &ActorRef<Self>) {
        if let Err(e) = result {
            tracing::error!("Command failed (fire-and-forget): {e:?}");
        }
    }
}
```

[`tell` Error Logging](guides/tell_error_logging.md) describes the hook and the generated code in full.

## Dead Letters

When a send finds the channel closed, exceeds its own time limit, loses its reply channel, or is discarded at shutdown, rsActor records a dead letter with structured tracing. See [Dead Letter Tracking](advanced/dead_letters.md) for the cases and for what is not recorded.
