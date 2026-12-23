# Weak Reference Demo

`ActorWeak<T>`, a reference that does not keep its actor running. The example takes a weak reference to a `PingActor`, upgrades it while the actor is running, and then drops the only `ActorRef` to show that the actor stops and that the weak reference reports it. [Weak References](../advanced/weak_references.md) covers when to hold one.

## What to look at

- `ActorRef::downgrade(&actor_ref)` creates the `ActorWeak<PingActor>`. `weak_ref.identity()` is available for as long as the weak reference exists, before and after the actor stops.
- `weak_ref.upgrade()` returns `Option<ActorRef<PingActor>>`. A weak reference cannot send a message; the `ActorRef` from `upgrade()` can, and steps 2 and 4 use it for `ask(Ping)` and `ask(GetStatus)`. The upgraded reference is a strong reference like any other, and it is dropped at the end of each `if let` block.
- Step 5 is `drop(actor_ref)`. No other strong reference is left, so the actor stops on its own, without `stop()` or `kill()`. The log line "Actor termination due to all actor_ref instances being dropped" marks that, and `on_stop` runs with `killed: false`.
- After the drop, `weak_ref.is_alive()` is `false` and `weak_ref.upgrade()` is `None`. Both are point-in-time checks: `is_alive()` can change between the call and the next operation, which is why code that wants to send goes through `upgrade()` and not through `is_alive()` followed by a send.
- Step 7 awaits `join_handle`. The actor has already stopped by then; the await collects `ActorResult::Completed { actor, killed: false }`, and the actor value still carries its `ping_count` of 3.

## Source

`examples/weak_reference_demo.rs`, without its license header:

```rust,ignore
{{#include ../../../examples/weak_reference_demo.rs:4:}}
```

## Running

```bash
cargo run --example weak_reference_demo
```

Without the log lines, the output from step 5 on is:

```text
5. Dropping strong actor reference...
6. Checking weak reference after dropping strong reference:
   Weak reference is_alive: false
   Failed to upgrade weak reference - actor is no longer available
7. Waiting for the actor's result...
   Actor stopped with result: Completed { actor: PingActor { name: "TestActor", ping_count: 3 }, killed: false }
8. Final weak reference check:
   Weak reference is_alive: false
   Expected: weak reference cannot be upgraded after actor termination
```
