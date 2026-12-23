## Blocking Task Actors

While Tokio and `rsActor` are designed for asynchronous operations, there are scenarios where you need to integrate with blocking code, such as CPU-bound computations, synchronous I/O libraries, or FFI calls.

Running blocking code directly within an actor's message handler (which runs on a Tokio worker thread) can stall the Tokio runtime, preventing other asynchronous tasks from making progress. To handle this, Tokio provides `tokio::task::spawn_blocking`.

`rsActor` facilitates interaction with tasks running in `spawn_blocking` by providing blocking message sending methods: `blocking_ask` and `blocking_tell` on `ActorRef`.

### When to Use `spawn_blocking` with Actors

1.  **CPU-Bound Work**: For lengthy computations that would otherwise block an async task for too long.
2.  **Synchronous Libraries**: When interacting with libraries that use blocking I/O or do not have an async API.
3.  **FFI Calls**: If foreign function interface calls are blocking.

### Pattern: Actor Managing a Blocking Task

A common pattern is an actor that either:
*   Offloads specific blocking operations to `spawn_blocking` within its message handlers.
*   Manages a dedicated, long-running blocking task that communicates with the actor.

The following actor starts a dedicated blocking task in `on_start`. The task produces a value every 500 ms and sends it to the actor with `blocking_tell`:

```rust
use rsactor::{message_handlers, Actor, ActorRef};
use std::time::Duration;

struct Reading(f64);

struct SensorActor {
    latest: Option<f64>,
}

impl Actor for SensorActor {
    type Args = ();
    type Error = anyhow::Error;
    type IdleEvent = ();

    async fn on_start(_: Self::Args, actor_ref: &ActorRef<Self>) -> Result<Self, Self::Error> {
        let task_actor_ref = actor_ref.clone(); // For task -> actor communication

        tokio::task::spawn_blocking(move || loop {
            std::thread::sleep(Duration::from_millis(500)); // Blocking work
            let value = rand::random::<f64>() * 100.0;

            // Returns at once while the mailbox has room, and waits on this
            // thread when it is full.
            if task_actor_ref.blocking_tell(Reading(value), None).is_err() {
                break; // The actor has stopped
            }
        });

        Ok(SensorActor { latest: None })
    }
}

#[message_handlers]
impl SensorActor {
    #[handler]
    async fn handle_reading(&mut self, msg: Reading, _: &ActorRef<Self>) {
        self.latest = Some(msg.0);
    }
}
```

The task holds a clone of the `ActorRef`, so this actor does not end when the other references are dropped. It runs until `stop()` or `kill()`. After that `blocking_tell` returns an error and the task leaves its loop.

For the other direction, from the actor to the task, use a channel: the task owns the receiver and the actor keeps the sender in a field. The [Blocking Task](../examples/blocking_task.md) example does both. Its task reads commands from a `tokio::sync::mpsc` channel with `try_recv`.

### `blocking_tell` and `blocking_ask`

These methods of `ActorRef` wait on the calling thread instead of returning a future:

*   **`blocking_tell(message, timeout: Option<Duration>)`**: Sends a message and blocks the current thread until enqueued. Fire-and-forget.
*   **`blocking_ask(message, timeout: Option<Duration>)`**: Sends a message and blocks until the actor processes it and a reply is received.

#### Timeout Behavior

- **`timeout: None`**: Waits on the calling thread without a time limit: `blocking_tell` while the mailbox is full, `blocking_ask` until the reply arrives.
- **`timeout: Some(duration)`**: Bounds the wait, which is also made on the calling thread, and returns `Error::Timeout` when the time is up. The deadline is kept by that thread and does not need a runtime.

#### Where They Can Be Called

These methods can be called from a thread without a runtime (one started with `std::thread::spawn`), from a `spawn_blocking` task, and from any thread of a multi-thread Tokio runtime outside a `LocalSet`. In a task of a `current_thread` runtime, and on the thread that drives such a runtime, they panic whenever they would have to wait: `blocking_ask` always, `blocking_tell` when the mailbox is full. From async code on a multi-thread runtime prefer `tell` and `ask`: a blocking call holds its worker thread.

### Considerations

*   **Thread Pool**: `spawn_blocking` uses a dedicated thread pool in Tokio. Be mindful of pool size if spawning many blocking tasks.
*   **Communication**: Use `ActorRef` with `blocking_*` methods for task-to-actor communication, and Tokio MPSC channels for actor-to-task communication.
*   **Shutdown**: Ensure graceful shutdown of blocking tasks when the managing actor stops.

By using `spawn_blocking` and the `blocking_*` methods, `rsActor` allows you to integrate synchronous, blocking code into your asynchronous actor system.
