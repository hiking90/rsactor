# Basic Usage

A counter actor that answers `Increment` and `Decrement` through `ask` and prints a line on two periodic timers through the idle channel. The example covers what most actors use: `Actor::on_start`, a `#[message_handlers]` block, idle events, a graceful stop and the `ActorResult`.

## What to look at

- `MyActor::on_start` builds the actor from `Args` (the initial count) and registers two `IntervalStream`s with `ActorRef::subscribe_idle`, each mapped to one variant of `Tick`. `type IdleEvent = Tick` names the type those streams yield.
- `MyActor::on_idle` receives one `Tick` per call. Idle events have lower priority than messages: the runtime polls them after the mailbox.
- `main` spawns the actor with `spawn_with_options::<MyActor>(100, SpawnOptions::new().with_idle())`. The idle channel is off by default. Without `with_idle()`, `subscribe_idle` fails with an `IdleSubscribeError` that carries `Error::IdleChannelNotEnabled`, and the `?` in `on_start` would turn that into a failed start.
- `handle_increment` and `handle_decrement` return `u32`. A handler's return type is the reply type of `ask`, which is why `main` can write `let count_after_inc: u32 = actor_ref.ask(Increment).await?`.
- `actor_ref.stop().await` returns once the stop signal is queued. The actor first handles the messages that were already in its mailbox and then ends its task. `join_handle.await` waits for that and returns the `ActorResult`.
- `ActorResult::Completed { actor, killed }` hands the actor value back, so `main` reads the final `count` from it. `killed` is `false` after `stop()`.

## Source

`examples/basic.rs`, without its license header:

```rust,ignore
{{#include ../../../examples/basic.rs:4:}}
```

## Running

```bash
cargo run --example basic
```

The two `sleep` calls in `main` make the run last about 1.5 seconds. Between the tick lines and the log output it prints the three replies (101, 100, 101) and ends with:

```text
Actor stopped. Final count: 101. Killed: false
Main function finished.
```
