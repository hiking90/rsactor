# Actor Control

The `ActorControl` trait provides **type-erased lifecycle management** for actors. It allows you to manage different actor types through a unified interface without knowing their message types.

## Use Case

When you need to manage a collection of actors of different types (e.g., stopping all actors during shutdown), `ActorControl` lets you store them in a single `Vec` and control their lifecycle uniformly.

## ActorControl — Strong Reference

<!-- doctest
use rsactor::{spawn, Actor};

#[derive(Actor)]
struct WorkerActor;

#[derive(Actor)]
struct LoggerActor;

#[derive(Actor)]
struct CacheActor;

async fn example() {
let (worker_ref, _) = spawn::<WorkerActor>(WorkerActor);
let (logger_ref, _) = spawn::<LoggerActor>(LoggerActor);
let (cache_ref, _) = spawn::<CacheActor>(CacheActor);
{block}
}
-->

```rust
use rsactor::ActorControl;

// Store different actor types in a single collection
let controls: Vec<Box<dyn ActorControl>> = vec![
    (&worker_ref).into(),   // ActorRef<WorkerActor>
    (&logger_ref).into(),   // ActorRef<LoggerActor>
    (&cache_ref).into(),    // ActorRef<CacheActor>
];

// Check status of all actors
for control in &controls {
    println!("Actor {} alive: {}", control.identity(), control.is_alive());
}

// Ask all actors to stop gracefully
for control in &controls {
    control.stop().await;
}

// Wait until each one has stopped
for control in &controls {
    control.wait_stopped().await;
}
```

`stop()` returns no value. Its future resolves once the stop signal is in the actor's mailbox, not when the actor has stopped; `wait_stopped()` is the call that waits for the end.

## Available Methods

| Method | Description |
|--------|-------------|
| `identity()` | Returns the actor's `Identity` |
| `is_alive()` | Checks if the actor is still running, at the moment of the call. A `true` result does not guarantee that a later send succeeds |
| `stop()` | Asks the actor to stop gracefully (async). Messages queued ahead of the stop signal are still processed |
| `kill()` | Asks the actor to terminate without processing the messages still queued. A handler that is already running finishes first |
| `wait_stopped()` | Resolves once the actor has stopped (async). It returns no `ActorResult`; that comes from the `JoinHandle` of `spawn` |
| `downgrade()` | Creates a `Box<dyn WeakActorControl>` |
| `clone_boxed()` | Clones the control reference. `Box<dyn ActorControl>` implements `Clone` through it |
| `debug_fmt()` | Formats the reference. `Box<dyn ActorControl>` implements `Debug` through it |

Awaiting `wait_stopped()` from inside a handler or lifecycle method of the same actor never resolves.

## WeakActorControl — Weak Reference

`WeakActorControl` does not keep actors alive. `identity()` and `is_alive()` work on the weak reference; stopping or killing the actor requires `upgrade()` first:

```rust
use rsactor::{ActorRef, WeakActorControl};

let weak_controls: Vec<Box<dyn WeakActorControl>> = vec![
    ActorRef::downgrade(&worker_ref).into(),
    ActorRef::downgrade(&logger_ref).into(),
];

for control in &weak_controls {
    println!("Actor {} might be alive: {}", control.identity(), control.is_alive());

    if let Some(strong) = control.upgrade() {
        strong.stop().await;
    }
}
```

`upgrade()` returns `None` once no strong reference is left, and also once the actor's runtime loop has exited, even if strong references still exist elsewhere.

## Conversion

`ActorControl` is automatically implemented for all `ActorRef<T>` types:

<!-- doctest
use rsactor::{spawn, Actor, ActorControl, ActorRef, WeakActorControl};

#[derive(Actor)]
struct WorkerActor;

async fn example() {
let (actor_ref, _) = spawn::<WorkerActor>(WorkerActor);
{block}
}
-->

```rust
// From a reference (clones the `ActorRef`)
let control: Box<dyn ActorControl> = (&actor_ref).into();

// Similarly for weak references
let weak: Box<dyn WeakActorControl> = ActorRef::downgrade(&actor_ref).into();

// From ownership transfer
let control: Box<dyn ActorControl> = actor_ref.into();
```

## Combining with Handler Traits

Handler traits (`TellHandler`, `AskHandler`) also provide access to `ActorControl` via `as_control()`:

<!-- doctest
use rsactor::{message_handlers, spawn, Actor, ActorRef, TellHandler};

#[derive(Actor)]
struct PingActor;

struct PingMsg;

#[message_handlers]
impl PingActor {
    #[handler]
    async fn handle_ping(&mut self, _msg: PingMsg, _: &ActorRef<Self>) {}
}

async fn example() -> rsactor::Result<()> {
let (actor_ref, _) = spawn::<PingActor>(PingActor);
{block}
Ok(())
}
-->

```rust
let handler: Box<dyn TellHandler<PingMsg>> = (&actor_ref).into();

// Access lifecycle through handler
let control = handler.as_control();
if control.is_alive() {
    handler.tell(PingMsg).await?;
}
```

See [Handler Traits](handler_traits.md) for the traits themselves.
