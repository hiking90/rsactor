## Async Actors

Actors in `rsActor` are inherently asynchronous, thanks to their integration with Tokio. However, the term "Async Actor" here refers to actors that, within their message handlers or lifecycle methods, perform operations that involve `.await`ing other asynchronous tasks. This is a common pattern for I/O-bound work or when an actor needs to coordinate with other asynchronous services.

`rsActor` supports this directly: message handlers (`handle` method) and lifecycle hooks (`on_start`, `on_idle`, `on_stop`) can be written as `async fn`. The future each of them returns has to be `Send`.

### Example: Actor Performing Async Work in `handle`

Consider an actor that, upon receiving a message, needs to perform an asynchronous HTTP request or a database query.

```rust
use rsactor::{Actor, ActorRef, Message, spawn};
use anyhow::Result;
use tracing::info;
use tokio::time::{sleep, Duration};

#[derive(Debug)]
struct AsyncWorkerActor {
    worker_id: u32,
}

impl Actor for AsyncWorkerActor {
    type Args = u32; // Worker ID
    type Error = anyhow::Error;
    type IdleEvent = ();

    async fn on_start(worker_id: Self::Args, actor_ref: &ActorRef<Self>) -> Result<Self, Self::Error> {
        info!("AsyncWorkerActor (id: {}, worker_id: {}) starting", actor_ref.identity(), worker_id);
        Ok(AsyncWorkerActor { worker_id })
    }
}

// Message to perform an async task
struct PerformAsyncTaskMsg {
    task_data: String,
    delay_ms: u64,
}

impl Message<PerformAsyncTaskMsg> for AsyncWorkerActor {
    type Reply = String; // Result of the async task

    async fn handle(&mut self, msg: PerformAsyncTaskMsg, actor_ref: &ActorRef<Self>) -> Self::Reply {
        info!(
            "Actor (id: {}, worker_id: {}) received async task: {}. Will delay for {}ms",
            actor_ref.identity(),
            self.worker_id,
            msg.task_data,
            msg.delay_ms
        );

        // Simulate an asynchronous operation (e.g., an HTTP call, DB query)
        sleep(Duration::from_millis(msg.delay_ms)).await;

        let result = format!(
            "Task '{}' completed by worker {} after {}ms",
            msg.task_data,
            self.worker_id,
            msg.delay_ms
        );
        info!("Actor (id: {}) finished async task: {}", actor_ref.identity(), result);
        result
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt::init();
    let (actor_ref, jh) = spawn::<AsyncWorkerActor>(101); // Spawn with worker_id 101

    let task1 = PerformAsyncTaskMsg { task_data: "Process Payment".to_string(), delay_ms: 100 };
    let task2 = PerformAsyncTaskMsg { task_data: "Fetch User Data".to_string(), delay_ms: 50 };

    // Send messages and await replies
    // Since message handling is sequential for an actor, task2 will only start after task1's handle completes.
    let result1 = actor_ref.ask(task1).await?;
    info!("Main: Result 1: {}", result1);

    let result2 = actor_ref.ask(task2).await?;
    info!("Main: Result 2: {}", result2);

    actor_ref.stop().await;
    jh.await?;
    Ok(())
}

```

In this example:
- The `handle` method for `PerformAsyncTaskMsg` is `async`.
- It uses `tokio::time::sleep(...).await` to simulate a non-CPU-bound asynchronous operation.
- While the actor is `await`ing inside `handle`, its specific Tokio task yields control, allowing other Tokio tasks (including other actors or other asynchronous operations in the system) to run. However, this specific actor instance will not process further messages from its mailbox until the current `handle` method completes.

### Spawning Additional Tokio Tasks from an Actor

Sometimes, an actor might need to initiate multiple asynchronous operations concurrently or offload work to separate Tokio tasks without blocking its own message processing loop for the entire duration of that work. This is a common pattern for achieving higher concurrency within the scope of a single actor's responsibilities.

The pattern has three parts:
- A requester actor sends a task to a worker actor, together with its own `ActorRef`.
- The worker's handler uses `tokio::spawn` to launch a new asynchronous task for the actual work and returns. The worker is then free to take its next message while the spawned task runs.
- The spawned task, upon completion, sends its result back to the requester (or another designated actor) as a message.

The worker's handler looks like this. `Requester` is an actor with a handler for `WorkCompleted`:

<!-- doctest
use rsactor::{message_handlers, Actor, ActorRef};
use std::time::Duration;

#[derive(Actor)]
struct Requester;

#[derive(Actor)]
struct Worker;

struct WorkCompleted {
    task_id: usize,
    result: String,
}

#[message_handlers]
impl Requester {
    #[handler]
    async fn handle_work_completed(&mut self, _msg: WorkCompleted, _: &ActorRef<Self>) {}
}
-->

```rust
struct ProcessTask {
    task_id: usize,
    data: String,
    requester: ActorRef<Requester>, // where the result goes
}

#[message_handlers]
impl Worker {
    #[handler]
    async fn handle_process_task(&mut self, msg: ProcessTask, _: &ActorRef<Self>) {
        let ProcessTask { task_id, data, requester } = msg;

        // The work runs in a task of its own.
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(1)).await; // stands for the work
            let result = format!("Result of task {task_id} with data '{data}'");

            // Send the result back to the requester
            if let Err(e) = requester.tell(WorkCompleted { task_id, result }).await {
                eprintln!("Failed to send result for task {task_id}: {e}");
            }
        });
        // The handler returns here, and the worker takes its next message.
    }
}
```

The [Async Worker](../examples/async_worker.md) example is a complete program built this way.

### Considerations:

*   **Sequential Message Processing**: Even if an actor spawns other Tokio tasks, its own messages are still processed one by one from its mailbox. The `handle` method for a given message must complete before the next message is taken from the mailbox.
*   **State Management**: If spawned tasks need to interact with the actor's state, they must do so by sending messages back to the actor. Direct mutable access to `self` is not possible from a separately spawned `tokio::spawn` task that outlives the `handle` method's scope (unless using `Arc<Mutex<...>>` or similar, which moves away from the actor model's state encapsulation benefits for that specific piece of state).
*   **Error Handling**: Errors in spawned tasks need to be handled appropriately, potentially by sending an error message back to the parent actor or another designated error-handling actor.
*   **Graceful Shutdown**: If an actor spawns long-running tasks, consider how these tasks should behave when the actor itself is stopped. They might need to be cancelled or allowed to complete. `rsActor` itself doesn't automatically manage tasks spawned via `tokio::spawn` from within an actor; this is the developer's responsibility.

Async actors are fundamental to building responsive, I/O-bound applications with `rsActor`.
