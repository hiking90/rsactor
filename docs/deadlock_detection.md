# Deadlock Detection

rsActor provides runtime deadlock detection for `ask` cycles. When enabled, the framework detects circular `ask` dependencies **before** they cause an actual deadlock, preventing your application from hanging.

## Table of Contents

- [The Problem](#the-problem)
- [How It Works](#how-it-works)
- [Enabling Deadlock Detection](#enabling-deadlock-detection)
- [Detected Scenarios](#detected-scenarios)
- [Panic Behavior](#panic-behavior)
- [How to Fix Deadlocks](#how-to-fix-deadlocks)
- [Limitations](#limitations)
- [Performance Impact](#performance-impact)

---

## The Problem

rsActor actors process messages sequentially in a single message loop. When an actor uses `ask` inside a handler, it awaits the target actor's reply while its own message loop is paused. If two actors `ask` each other simultaneously, both message loops stall — neither can process the incoming request because they're waiting for a reply from the other.

```text
Actor A handler: actor_ref_b.ask(msg).await  ← waiting for B's reply, A's loop paused
Actor B handler: actor_ref_a.ask(msg).await  ← waiting for A's reply, B's loop paused
→ Both actors wait forever = deadlock
```

The simplest form is a self-ask:

```text
Actor A handler: actor_ref_a.ask(msg).await  ← waiting for own reply
                                                but own loop is paused = deadlock
```

This problem applies to all lifecycle hooks (`on_start`, message handlers, `on_idle`, `on_stop`) — any `ask` call from within an actor context can participate in a cycle.

## How It Works

rsActor uses a **wait-for graph**, a classic technique from database deadlock detection:

1. **Before** each `ask` call, the framework registers an edge in a global graph: `caller → callee`
2. It checks if adding this edge creates a cycle
3. If a cycle is found, it **panics immediately** instead of entering the deadlock
4. When `ask` completes (reply received), the edge is automatically removed via a drop guard

The graph is protected by a single `Mutex` to ensure the check-and-insert operation is atomic, preventing race conditions where two actors could simultaneously pass the check and then both enter a deadlock.

### Caller Identification

The framework uses `tokio::task_local!` to track which actor is currently executing. This is set automatically for all lifecycle hooks. Non-actor callers (e.g., `main` function, regular async tasks) are excluded from detection since they cannot participate in cycles — no other actor can `ask` them back.

## Enabling Deadlock Detection

Add the `deadlock-detection` feature flag:

```toml
[dependencies]
rsactor = { version = "0.18", features = ["deadlock-detection"] }
```

When the feature is disabled, all detection code is removed at compile time via `#[cfg(feature = "deadlock-detection")]` — there is **zero overhead** in production builds.

### Auto-Enabling in Debug Builds

Cargo does not natively support enabling features based on build profile. Here are practical approaches to automatically activate deadlock detection during development while keeping it disabled in release builds.

#### Approach 1: Cargo Aliases (Recommended)

Define aliases in `.cargo/config.toml` so development commands automatically include the feature:

```toml
# .cargo/config.toml
[alias]
dev-run = "run --features deadlock-detection"
dev-test = "test --features deadlock-detection"
```

Usage:

```bash
cargo dev-run                    # debug + deadlock detection
cargo dev-test                   # test + deadlock detection
cargo run --release              # release, no detection overhead
```

This is the simplest approach and requires no build script changes.

#### Approach 2: Makefile / justfile

Centralize all development commands in a Makefile or [justfile](https://github.com/casey/just):

```makefile
# Makefile
DEADLOCK_FLAGS = --features deadlock-detection

run:
	cargo run $(DEADLOCK_FLAGS)

test:
	cargo test $(DEADLOCK_FLAGS)

release:
	cargo build --release
```

```just
# justfile
run:
    cargo run --features deadlock-detection

test:
    cargo test --features deadlock-detection

release:
    cargo build --release
```

#### Approach 3: build.rs Auto-Detection

For fully automatic activation, add a `build.rs` to your application crate that emits a custom cfg based on the build profile, combined with a crate-level feature that activates rsactor's deadlock detection:

```toml
# Cargo.toml
[features]
deadlock-detection = ["rsactor/deadlock-detection"]

[dependencies]
rsactor = "0.18"
```

```rust,no_run
// build.rs
fn main() {
    // Cargo sets PROFILE to "debug" or "release"
    let profile = std::env::var("PROFILE").unwrap();

    println!("cargo::rustc-check-cfg=cfg(debug_build)");

    if profile == "debug" {
        println!("cargo:rustc-cfg=debug_build");
    }
}
```

Then in your `main.rs`:

```rust
// Emit a compile_error if debug build without the feature.
// This serves as a reminder to enable the feature during development.
#[cfg(all(debug_build, not(feature = "deadlock-detection")))]
compile_error!(
    "Enable deadlock detection in debug builds: \
     cargo run --features deadlock-detection"
);
```

> **Note:** Cargo features cannot be activated from `build.rs` — `build.rs` can only emit `rustc-cfg` flags. The `compile_error!` approach acts as a guardrail that reminds developers to pass the feature flag during debug builds.

## Detected Scenarios

| Scenario | Example | Detected? |
|----------|---------|-----------|
| Self-ask | A → A | Yes |
| 2-actor cycle | A → B → A | Yes |
| N-actor chain | A → B → C → ... → A | Yes |
| Sequential asks (no cycle) | A → B, then A → C | No false positive |
| Non-actor caller | main → A | Skipped (no cycle possible) |

## Panic Behavior

Deadlocks are **design errors**, not recoverable runtime conditions. Following Rust's convention (like index-out-of-bounds), the framework panics with a descriptive message:

```text
thread 'tokio-runtime-worker' panicked at .../src/deadlock.rs:208:9:
Deadlock detected: ask cycle my_app::MyActorA(#1) -> my_app::MyActorB(#2) -> my_app::MyActorA(#1)
This is a design error. Use `tell` to break the cycle, or restructure actor dependencies.
```

The first line is Rust's own: the thread that ran the handler, and the place in rsactor's source where the check is made, which differs between versions. The panic message includes:
- The operation that closed the cycle (`ask`, `ask_priority`, `blocking_ask`, ...)
- The full cycle path with actor type names and IDs
- Guidance on how to fix the issue

### What Happens After the Panic

1. The actor that attempted the cycle-forming `ask` panics
2. Its reply channel is dropped, causing the upstream `ask` to receive an error
3. The wait-for graph entry is cleaned up by a drop guard (even during panics)
4. The Mutex is released before panicking to prevent poisoning

## How to Fix Deadlocks

### 1. Replace `ask` with `tell` to Break the Cycle

The most common fix — if one direction doesn't need a synchronous reply, use `tell`:

<!-- doctest
use rsactor::{message_handlers, Actor, ActorRef};

#[derive(Actor)]
struct ActorA {
    actor_b: ActorRef<ActorB>,
}
#[derive(Actor)]
struct ActorB;

struct Request {
    data: String,
}
struct Response(usize);
struct QueryB;
struct NotifyB {
    data: String,
}

#[message_handlers]
impl ActorB {
    #[handler]
    async fn handle_query(&mut self, _msg: QueryB, _: &ActorRef<Self>) -> usize {
        0
    }

    #[handler]
    async fn handle_notify(&mut self, msg: NotifyB, _: &ActorRef<Self>) {
        let _ = msg.data;
    }
}
-->

```rust
// Before (deadlock-prone): the handler of A waits for B
#[message_handlers]
impl ActorA {
    #[handler]
    async fn handle_request(
        &mut self,
        _msg: Request,
        _: &ActorRef<Self>,
    ) -> rsactor::Result<Response> {
        let result = self.actor_b.ask(QueryB).await?; // A waits for B
        Ok(Response(result))
    }
}
```

```rust
// After (deadlock-free): the handler of A does not wait for B
#[message_handlers]
impl ActorA {
    #[handler]
    async fn handle_request(
        &mut self,
        msg: Request,
        _: &ActorRef<Self>,
    ) -> rsactor::Result<()> {
        self.actor_b.tell(NotifyB { data: msg.data }).await?; // fire-and-forget
        Ok(())
    }
}
```

### 2. Restructure Actor Dependencies

Introduce a mediator actor or restructure the dependency graph to eliminate cycles:

```text
// Before: A ↔ B (bidirectional ask)
// After:  A → Mediator ← B (no cycles)
```

### 3. Use Callbacks or Channels

Pass a `oneshot::Sender` in a `tell` message instead of using `ask`, and wait for the answer outside the handler. A handler that awaits the receiver itself waits for B exactly as an `ask` does, and the detector does not see that wait.

```rust
struct RequestWithCallback {
    data: String,
    reply_tx: tokio::sync::oneshot::Sender<Response>,
}

#[message_handlers]
impl ActorA {
    #[handler]
    async fn handle_request(
        &mut self,
        msg: Request,
        actor_ref: &ActorRef<Self>,
    ) -> rsactor::Result<()> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let request = RequestWithCallback {
            data: msg.data,
            reply_tx: tx,
        };
        self.actor_b.tell(request).await?;

        // A task waits for the answer and hands it to A as a message of its
        // own, so this handler returns and A keeps processing its mailbox.
        let actor_a = actor_ref.clone();
        tokio::spawn(async move {
            if let Ok(response) = rx.await {
                let _ = actor_a.tell(response).await;
            }
        });
        Ok(())
    }

    #[handler]
    async fn handle_response(&mut self, _response: Response, _: &ActorRef<Self>) {
        // Use the answer of B
    }
}

#[message_handlers]
impl ActorB {
    // B answers through the channel, not through a reply
    #[handler]
    async fn handle_request(&mut self, msg: RequestWithCallback, _: &ActorRef<Self>) {
        let _ = msg.reply_tx.send(Response(msg.data.len()));
    }
}
```

## Limitations

- **`blocking_ask` from non-actor contexts**: Not tracked, because no actor is known as the caller. A `spawn_blocking` closure or a thread started by a handler is such a context: if the handler waits for it, its `blocking_ask` can close a cycle that hangs silently. (Calls made *directly* in an actor's handler **are** tracked, and a cycle panics immediately.)
- **Concurrent asks in a handler**: Fully tracked — the wait-for graph is a multiset, so `tokio::join!`-style concurrent `ask` calls each register their own edge and are all considered when searching for cycles.
- **Stored ask futures (false-positive risk)**: An edge means "this `ask` is outstanding", and it lives as long as the ask *future*. If a handler polls an `ask` once and then stores the unresolved future in actor state (e.g. a `FuturesUnordered` driven from `on_idle`), the detector treats the actor as blocked even though it keeps processing messages — a later ask back into it can panic on a phantom cycle in a perfectly healthy system. Don't store ask futures across handler invocations; use `tell` with a callback channel instead.
- **`ask` raced in `select!` or an outer `timeout` (false-positive risk)**: The detector cannot see that the handler may stop waiting. If a handler of A runs `select! { _ = b.ask(Q) => .., _ = c.ask(Q) => .. }` and B's handler asks A, B panics with a cycle, although C's reply would have ended A's wait and let A answer B. Don't race an `ask` to an actor that may ask back; use `tell` with a callback channel instead.
- **`ask_priority` to an actor that is stopping (false-positive risk)**: A graceful stop closes the priority channel before `on_stop` runs. An `ask_priority` sent after that fails at once with `Error::Send` and is not part of any cycle. One that was still waiting for the occupied slot when the channel closed, or was just being sent, fails as well, but its edge remains until the calling task has run again. If `on_stop`, or the handler of a priority message still processed after the close, asks the caller before that, one of the two asks panics with a cycle that would have resolved itself. Don't `ask` an actor from either of them if it may send `ask_priority` to the stopping actor; use `tell` instead. (After a `kill()` the channel stays open while `on_stop` runs, so there such a cycle is real and lasts until the `timeout` of the `ask_priority`.)
- **`tokio::spawn` inside handlers**: New tokio tasks don't inherit the `task_local` actor identity, so `ask` calls from spawned tasks are not tracked. If the handler awaits such a task, a cycle through it hangs silently.

Besides `ask` cycles, the feature also detects one `tell`-side hazard: a no-timeout `tell`/`stop`/`blocking_tell` issued to the actor's **own full mailbox** from inside one of its handlers panics immediately (the admission wait can never be satisfied — the mailbox's only consumer is parked awaiting that handler — and `kill()` cannot interrupt it). Bounded waits (`tell_with_timeout`, the priority variants) are exempt: they resolve as recoverable timeouts. A `tokio::time::timeout` or `select!` around a plain `tell` is not visible to the check, so that call still panics.

## Performance Impact

| Condition | Overhead |
|-----------|----------|
| Feature disabled (production) | **Zero** — all code removed at compile time |
| Feature enabled, non-actor caller | ~1 ns (`try_with` returns `None`, skip) |
| Feature enabled, actor `ask` call | ~100-500 ns (mutex lock + graph traversal) |

The wait-for graph only contains entries for currently in-flight `ask` calls, so it remains small. The graph traversal is O(n) where n is the number of concurrent `ask` calls.

---

## See Also

- [Debugging Guide](debugging_guide.md) - Error handling and dead letter tracking
- [Best Practices](best_practices.md) - Recommended patterns for actor design
- [FAQ](FAQ.md) - Common questions and answers
