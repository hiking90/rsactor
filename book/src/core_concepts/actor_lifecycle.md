## Actor Lifecycle

An actor runs as a single Tokio task. The task calls `on_start` to build the actor, then handles messages and idle events one at a time, and calls `on_stop` when the actor is told to end. The value the task returns, an `ActorResult`, tells how it ended.

The following actor implements all three lifecycle methods. `main` stops it and reads the result.

```rust
use anyhow::Result;
use futures::StreamExt;
use rsactor::{
    message_handlers, spawn_with_options, Actor, ActorRef, ActorResult, ActorWeak, SpawnOptions,
};
use std::time::Duration;
use tokio_stream::wrappers::IntervalStream;

struct Sampler {
    samples: u32,
}

impl Actor for Sampler {
    type Args = Duration;
    type Error = anyhow::Error;
    type IdleEvent = ();

    async fn on_start(period: Self::Args, actor_ref: &ActorRef<Self>) -> Result<Self, Self::Error> {
        // One idle event per period. The runtime owns the stream from here on.
        actor_ref.subscribe_idle(IntervalStream::new(tokio::time::interval(period)).map(|_| ()))?;
        Ok(Sampler { samples: 0 })
    }

    async fn on_idle(&mut self, _event: (), _actor_weak: &ActorWeak<Self>) -> Result<(), Self::Error> {
        self.samples += 1;
        Ok(())
    }

    async fn on_stop(&mut self, actor_weak: &ActorWeak<Self>, killed: bool) -> Result<(), Self::Error> {
        println!(
            "{} stopping after {} samples (killed: {killed})",
            actor_weak.identity(),
            self.samples
        );
        Ok(())
    }
}

struct GetSamples;

#[message_handlers]
impl Sampler {
    #[handler]
    async fn handle_get_samples(&mut self, _: GetSamples, _: &ActorRef<Self>) -> u32 {
        self.samples
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    // `on_idle` is called only for an actor spawned with the idle channel.
    let (actor_ref, join_handle) =
        spawn_with_options::<Sampler>(Duration::from_millis(10), SpawnOptions::new().with_idle());

    tokio::time::sleep(Duration::from_millis(50)).await;
    println!("samples so far: {}", actor_ref.ask(GetSamples).await?);

    actor_ref.stop().await;
    match join_handle.await? {
        ActorResult::Completed { actor, killed } => {
            println!("completed with {} samples (killed: {killed})", actor.samples);
        }
        ActorResult::Failed { failure, killed } => {
            println!("failed in {}: {} (killed: {killed})", failure.phase(), failure.error());
        }
    }
    Ok(())
}
```

### Spawning

`spawn`, `spawn_with_mailbox_capacity` and `spawn_with_options` create the actor's queues, start its task and return an `ActorRef<T>` and a `JoinHandle<ActorResult<T>>` without waiting for `on_start`. A message sent before `on_start` has returned waits in the mailbox.

`SpawnOptions` turns on what `spawn` leaves off:

- `with_idle()` enables the idle channel, which `subscribe_idle` and `on_idle` need.
- `with_priority()` enables the priority channel, which `tell_priority` and `ask_priority` need.
- `mailbox_capacity(n)` sets the size of the mailbox.

### Starting: `on_start`

The task first awaits `on_start(args, &actor_ref)` with the arguments that were given to the spawn function. `on_start` is the only required method, and it is where the actor value is created. An actor can therefore acquire what it needs with `.await` (a connection, a file) and keep it in a plain field.

- `Ok(actor)`: the task enters its loop.
- `Err(error)`: no actor value exists and `on_stop` is not called. The task returns `ActorResult::Failed` with the failure `ActorFailure::OnStart { error }`.

`on_start` and the message handlers receive `&ActorRef<Self>`; `on_idle` and `on_stop` receive `&ActorWeak<Self>`. Do not store a clone of that `ActorRef` in the actor itself: the actor would keep itself running after every other reference is gone. Store `actor_ref.downgrade()` instead, as [Weak References](../advanced/weak_references.md) describes.

### Running: messages and idle events

After `on_start` the task waits on the actor's queues and takes one item at a time. When more than one is ready, it takes them in this order:

1. a `kill()` signal
2. a message in the priority channel
3. a stream newly registered with `subscribe_idle`, which it adds to the actor's idle streams
4. a message in the mailbox, which includes the signal of `stop()`
5. an event from one of the idle streams, which it passes to `on_idle`

A message handler or an `on_idle` call runs to its end before the task looks at the queues again. Handlers therefore never run at the same time as each other or as `on_idle`, and each of them has `&mut self`. No message, idle event or `kill()` interrupts a running handler either; only a panic, or the cancellation of the actor's task, ends one early.

Idle events come last, so an actor whose mailbox never runs empty does not reach them. With Tokio older than 1.44 the order has one exception: once the task has used up its cooperative budget, up to 256 idle events can run ahead of waiting messages and of a `kill()`.

`on_idle` returns `Result<(), Self::Error>`, and an `Err` ends the actor: the task calls `on_stop` and returns `ActorResult::Failed`. A message handler is different. A handler whose reply is an `Err` does not end the actor; the reply goes to the caller of `ask`, or to `on_tell_result` for a `tell`.

An idle stream that ends is removed. The other streams and the actor keep running.

### Stopping

Four things end the loop.

| Cause | Messages still in the mailbox | `on_stop` receives |
|-------|-------------------------------|--------------------|
| `actor_ref.stop().await` | Those queued ahead of the stop signal are handled first. Those queued behind it are discarded | `killed = false` |
| `actor_ref.kill()` | Discarded | `killed = true` |
| The last `ActorRef` is dropped | None is left: a queued message holds a reference of its own, so the actor does not end before it is handled | `killed = false` |
| `on_idle` returns `Err` | Discarded | `killed = false` |

- `stop()` is an `async fn` that returns `()`. It puts a stop signal into the mailbox behind the messages already there and returns as soon as the signal is queued. It waits for room when the mailbox is full, as `tell` does, and it does not wait for the actor to end.
- A graceful stop also closes the priority channel, if the actor has one. Priority messages already in it are handled before `on_stop`; a priority send that comes later fails with `Error::Send`.
- `kill()` is a plain function that returns `()`. Its signal travels through a channel of its own, which the task checks first, but only when it returns to its loop: a handler that is running finishes first, and a handler that never returns keeps the actor from being killed.
- A discarded `tell` is recorded as a [dead letter](../advanced/dead_letters.md). A discarded `ask` returns `Error::Receive` to its caller.

`on_stop` is the place for cleanup that needs `.await` or that depends on `killed`. It is not called when `on_start` failed, when a handler or a lifecycle method panics, or when the task is aborted. Cleanup that must happen in those cases too belongs in `Drop` implementations.

### Waiting for the end

`stop()` and `kill()` deliver a signal and return. Two things tell when the actor has ended:

- The `JoinHandle` that the spawn function returned resolves with the `ActorResult` once the task has returned.
- `actor_ref.wait_stopped().await` resolves once the loop has exited and the mailbox is closed. It works on every clone of the `ActorRef` and through [`ActorControl`](../advanced/actor_control.md), and it returns nothing.

<!-- doctest
use rsactor::{spawn, Actor};

#[derive(Actor)]
struct MyActor;

async fn example() {
let (actor_ref, _join_handle) = spawn::<MyActor>(MyActor);
{block}
}
-->

```rust
actor_ref.stop().await;
actor_ref.wait_stopped().await;
assert!(!actor_ref.is_alive());
```

`wait_stopped()` resolves when the mailbox closes. At that moment the task can still be discarding the messages that were left in the queues, so await the `JoinHandle` instead when that matters, for example before reading a dead letter count. Awaiting `wait_stopped()` on the actor's own reference from inside one of its handlers never completes: the loop that would close the mailbox is waiting for that handler.

### The result

Awaiting the `JoinHandle` gives `Result<ActorResult<T>, JoinError>`.

- `Ok(ActorResult::Completed { actor, killed })`: every lifecycle method that ran returned `Ok`. `actor` is the actor value as `on_stop` left it.
- `Ok(ActorResult::Failed { failure, killed })`: a lifecycle method returned `Err`. `failure` is an `ActorFailure<T>`, whose variant names the method.
- `Err(JoinError)`: the task panicked or was aborted. A panic in a lifecycle method or a message handler is not turned into an `ActorResult`.

| `ActorFailure` variant | What happened |
|------------------------|---------------|
| `OnStart { error }` | `on_start` returned `Err`. There is no actor value |
| `OnIdle { actor, error }` | `on_idle` returned `Err`, and the `on_stop` that followed returned `Ok` |
| `OnStop { actor, error }` | `on_stop` returned `Err` after a stop, a kill or the drop of the last reference |
| `OnIdleThenOnStop { actor, error, stop_error }` | `on_idle` returned `Err`, and so did the `on_stop` that followed. `error` is the one of `on_idle` |

`killed` is `true` only when the actor was ended by `kill()`.

`ActorFailure` is `#[non_exhaustive]`, so a `match` on it needs a `_` arm. Its accessors `phase()`, `error()`, `actor()` and `stop_error()` work on every variant. [`ActorResult`](../error_handling/actor_result.md) lists the methods of the result itself.
