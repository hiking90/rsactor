# Ask Join Demo

Handlers that start long work with `tokio::spawn` and return its `JoinHandle<T>` as the reply, and callers that use `ActorRef::ask_join` to receive the task's result in one call. The actor's handler returns as soon as the task is spawned, so the actor handles further messages while the tasks run.

## What to look at

- `handle_heavy_computation` returns `JoinHandle<u64>` and `handle_file_processing` returns `JoinHandle<String>`. Each increments `task_counter`, spawns the work and returns the handle; neither awaits it.
- In `main`, three client tasks call `worker_ref.ask_join(task)` at the same time. `ask_join` sends the message, receives the `JoinHandle` as the reply and awaits it, so each client gets the `u64` itself. The three computations sleep one to three seconds and overlap: the whole section takes as long as the slowest task.
- `handle_panic_task` spawns a task that panics. `ask_join(PanicTask)` returns `Err(rsactor::Error::Join { identity, source, .. })`, where `source` holds Tokio's `JoinError` in an `Arc` and `source.is_panic()` is `true`. The actor is not affected and handles the messages that follow.
- The "Comparison with Regular ask" section sends the same message type both ways. `ask` yields the `JoinHandle<u64>`, which the caller awaits or aborts itself; `ask_join` yields the `u64`.
- `handle_get_task_count` is a handler that returns a plain value. It reports 8: three computations, three files and the two comparison tasks. `handle_panic_task` does not count itself.

Dropping an `ask_join` future, for example inside `tokio::time::timeout`, does not abort the spawned task: the `JoinHandle` is dropped and the task runs to its end with its result discarded. A caller that must cancel the work uses `ask` and calls `abort` on the handle.

## Source

`examples/ask_join_demo.rs`, without its license header:

```rust,ignore
{{#include ../../../examples/ask_join_demo.rs:4:}}
```

## Running

```bash
cargo run --example ask_join_demo
```

The run takes about six seconds. The error-handling section prints:

```text
=== ask_join Demo: Error Handling ===
Client: Sending a task that will panic to demonstrate error handling
✅ Correctly caught join error from actor ask_join_demo::WorkerActor(#1): task 24 panicked with message "This task intentionally panics!"
   The task panicked as expected
```

The task number in that line differs between runs.
