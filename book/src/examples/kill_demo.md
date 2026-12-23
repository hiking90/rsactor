# Kill Demo

An actor that is terminated with `kill()`, and the `ActorResult` that its join handle returns afterwards. The example shows only the kill path; `stop()` appears in the other examples.

## What to look at

- `DemoActor::on_stop` receives `killed: bool`. It is `true` here because the actor ends through `kill()`; after `stop()`, or after the last `ActorRef` is dropped, it is `false`.
- `actor_ref.kill()` is not `async` and does not wait. It queues a kill signal that the actor reads the next time it checks its control signals. A handler that is running finishes first, and messages still in the mailbox are discarded instead of handled. A kill has no effect once a graceful stop is in progress.
- `join_handle.await?` waits until the actor's task has ended, `on_stop` included.
- `main` matches on both variants. `ActorResult::Completed { actor, killed }` returns the actor value with `killed: true`: a killed actor whose `on_stop` returns `Ok` still completes. `ActorResult::Failed { failure, killed }` is the outcome when `on_start`, `on_idle` or `on_stop` returns an error; `failure.error()`, `failure.phase()` and `failure.actor()` describe it.

## Source

`examples/kill_demo.rs`, without its license header:

```rust,ignore
{{#include ../../../examples/kill_demo.rs:4:}}
```

## Running

```bash
cargo run --example kill_demo
```

Without the log lines the output is:

```text
=== Kill Termination Demo ===

Response: KillTestActor pong!
Calling kill() on the actor...
Waiting for actor to terminate...
Actor 'KillTestActor' completed. Killed: true

=== Demo Complete ===
```
