# Blocking Task

An actor that owns a synchronous background task. `SyncDataProcessorActor` starts the task with `tokio::task::spawn_blocking` in `on_start`. The task produces a value at an interval and sends it to the actor with `blocking_tell`; the actor sends commands to the task over a Tokio `mpsc` channel.

## What to look at

- `SyncDataProcessorActor::on_start` creates the `mpsc` channel, clones its own `ActorRef` for the task, and keeps the channel's sender and the task's `JoinHandle` in the actor (`task_sender`, `task_handle`).
- The task loop calls `thread::sleep`, then `task_actor_ref.blocking_tell(ProcessedData { .. }, None)`. `blocking_tell` returns as soon as the message is in the mailbox and waits on the calling thread only while the mailbox is full. `None` sets no time limit on that wait.
- After each send the task reads commands with `task_rx.try_recv()`, which does not wait. A command therefore takes effect after the current `thread::sleep`, up to one interval later.
- `handle_processed_data` multiplies the value by `factor` and stores it. `handle_task_command` forwards a `TaskCommand` to the task and returns `bool`, so the caller's `ask` learns whether the channel accepted it.
- `main` ends in this order: `ask(TaskCommand::Stop)`, `actor_ref.stop()`, `join_handle.await`, and then `actor.task_handle.await` on the actor value that `ActorResult::Completed` returns. The actor has no `on_stop`; joining the task is left to `main`.
- The task is usually still in `thread::sleep` when the actor stops. Its next `blocking_tell` then returns an error because the mailbox is closed, and the loop ends through `running = false`. The run prints a `Dead letter` warning for that message.

`blocking_tell` and `blocking_ask` are not limited to `spawn_blocking` threads. [Blocking Task Actors](../creating_actors/blocking_task_actors.md) lists the threads they can be called from and the ones where they panic.

## Source

`examples/actor_blocking_task.rs`, without its license header:

```rust,ignore
{{#include ../../../examples/actor_blocking_task.rs:4:}}
```

## Running

```bash
cargo run --example actor_blocking_task
```

The run takes about five seconds. The values are random; the lines printed by `main` look like this:

```text
Current state: factor=1.00, latest_value=Some(34.469895234873015)
Data age: 492.196125ms
Changing processing factor to 2.5...
Factor changed to: 2.50
Changing the sync task's data generation interval...
Successfully changed sync task interval
Updated state: factor=2.50, latest_value=Some(150.2710957653573)
Data age: 131.781375ms
Stopping actor...
Actor completed successfully. Killed: false
Final state: factor=2.50, latest_value=Some(150.2710957653573)
```
