# Async Worker

Two actors: `RequesterActor` hands tasks to `WorkerActor`, the worker runs each task in a spawned Tokio task, and the task sends the result back to the requester as a message. The example shows how an actor starts long work without holding up its own mailbox, and how the result returns to the actor that asked for it.

## What to look at

- `RequesterActor` takes the worker's `ActorRef<WorkerActor>` as its `Args` and keeps it in `worker_ref`.
- `RequesterActor::handle_request_work` sends `ProcessTask` to the worker with `tell`. The message carries `requester: ActorRef<RequesterActor>`, a clone of the handler's own `actor_ref`, which is the address the result is sent to.
- `WorkerActor::handle_process_task` moves the message's fields into `tokio::spawn` and returns. The handler does not await the work, so the worker takes the next `ProcessTask` while earlier tasks are still running. The five tasks of this run sleep one to three seconds each and overlap.
- The spawned task ends with `requester.tell(WorkCompleted { task_id, result })`. The result arrives at `RequesterActor::handle_work_completed` as an ordinary message, in completion order and not in request order.
- `handle_get_results` returns `Vec<String>`. `main` reads it with `requester_ref.ask(GetResults)` after sleeping six seconds, which is longer than the slowest task.
- `main` stops both actors and awaits both join handles. Neither actor tracks the spawned tasks, so nothing waits for them: `main` relies on the six-second sleep. The `Err` arm around `requester.tell` is where a result that came after the requester had stopped would be reported.

## Source

`examples/actor_async_worker.rs`:

```rust,ignore
{{#include ../../../examples/actor_async_worker.rs}}
```

## Running

```bash
cargo run --example actor_async_worker
```

The run takes about six seconds. The results are listed in the order the tasks finished:

```text
All received results:
1: Result of task 3 with data 'Task data 3' (took 1s)
2: Result of task 4 with data 'Task data 4' (took 2s)
3: Result of task 1 with data 'Task data 1' (took 2s)
4: Result of task 2 with data 'Task data 2' (took 3s)
5: Result of task 5 with data 'Task data 5' (took 3s)
Example completed successfully
```

Tasks that sleep for the same time can swap places from run to run.
