# ActorResult

The `ActorResult<T: Actor>` enum is returned when an actor's lifecycle completes. This is typically what you get when you `.await` the `JoinHandle` returned by `rsactor::spawn()`.

It provides detailed information about how the actor terminated. The two enums are defined as follows:

<!-- doctest
use rsactor::Actor;
-->

```rust
/// Phase-specific payload of a failed actor lifecycle.
#[derive(Debug)]
#[non_exhaustive]
pub enum ActorFailure<T: Actor> {
    /// `on_start` returned an error; the actor was never constructed.
    OnStart { error: T::Error },
    /// `on_idle` returned an error and the subsequent `on_stop` cleanup succeeded.
    OnIdle { actor: T, error: T::Error },
    /// `on_stop` returned an error during shutdown.
    OnStop { actor: T, error: T::Error },
    /// `on_idle` returned an error, and then `on_stop` also failed while cleaning up.
    OnIdleThenOnStop { actor: T, error: T::Error, stop_error: T::Error },
}

/// Result type returned when an actor's lifecycle completes.
#[derive(Debug)]
pub enum ActorResult<T: Actor> {
    /// Actor completed successfully and can be recovered.
    Completed {
        /// The successfully completed actor instance
        actor: T,
        /// Whether the actor was killed (`true`) or stopped gracefully (`false`)
        killed: bool,
    },
    /// Actor failed during one of its lifecycle phases.
    Failed {
        /// What failed, where, and what could be recovered.
        failure: ActorFailure<T>,
        /// `true` only if the actor was terminated by `kill()`; `false` in every other
        /// case, including `on_start` and `on_idle` errors
        killed: bool,
    },
}
```

### Variants

1.  **`ActorResult::Completed { actor: T, killed: bool }`**
    *   Indicates that the actor finished its lifecycle without any errors defined by `T::Error`.
    *   `actor`: The instance of the actor. You can retrieve it if you need to inspect its final state.
    *   `killed`: A boolean indicating if the actor was terminated via a `kill()` signal (`true`) or if it stopped gracefully, via `stop()` or because its last `ActorRef` was dropped (`false`).

2.  **`ActorResult::Failed { failure: ActorFailure<T>, killed: bool }`**
    *   Indicates that a lifecycle hook of the actor returned an error (`T::Error`).
    *   `failure`: The phase, the error, and the actor instance, which every variant except `OnStart` carries. Its accessors `phase()`, `error()`, `actor()` and `stop_error()` work on every variant; a `match` needs a `_` arm, because the enum is `#[non_exhaustive]`.
    *   `killed`: `true` only if the actor was ended by `kill()` and its `on_stop` then returned the error. It is `false` in every other case, an `on_start` or `on_idle` error included.

The task of an actor that panics returns no `ActorResult`: awaiting its `JoinHandle` gives `Err(JoinError)`.

### Utility Methods

`ActorResult` provides several helpful methods:

*   `is_completed()`: Returns `true` if the actor completed successfully.
*   `is_failed()`: Returns `true` if the actor failed.
*   `was_killed()`: Returns `true` if the actor was killed, regardless of completion or failure.
*   `stopped_normally()`: Returns `true` if `Completed` and not `killed`.
*   `is_startup_failed()`: Returns `true` if failed during `OnStart`.
*   `is_runtime_failed()`: Returns `true` if failed during `OnIdle` or `OnIdleThenOnStop`.
*   `is_stop_failed()`: Returns `true` if failed during `OnStop` or `OnIdleThenOnStop`.
*   `is_cleanup_failed()`: Returns `true` if failed during `OnIdleThenOnStop`.
*   `phase()`: Returns `Option<FailurePhase>`, whose variants are named after those of `ActorFailure`.
*   `actor()`: Returns `Option<&T>` to the actor instance if available.
*   `into_actor()`: Consumes self and returns `Option<T>`.
*   `error()`: Returns `Option<&T::Error>` if failed. For `OnIdleThenOnStop` it is the error of `on_idle`.
*   `into_error()`: Consumes self and returns `Option<T::Error>`.
*   `secondary_error()`: Returns the error of `on_stop` for `OnIdleThenOnStop`, and `None` otherwise. `into_secondary_error()` is the consuming form.
*   `has_actor()`: Returns `true` if the result contains an actor instance.
*   `into_result()`: Converts `ActorResult<T>` into `std::result::Result<T, T::Error>`. The `killed` flag and the phase are lost, and on failure so are the actor instance and the secondary error.
*   `into_parts()`: Converts `ActorResult<T>` into `(Option<T>, Option<T::Error>)`, the actor instance and the error as far as each exists.

### Example Usage

<!-- doctest -->

```rust
use rsactor::{spawn_with_options, Actor, ActorRef, ActorWeak, ActorResult, FailurePhase, SpawnOptions};
use anyhow::{Result, anyhow};

#[derive(Debug)]
struct MyErrActor;

impl Actor for MyErrActor {
    type Args = (bool, bool); // (fail_on_start, fail_on_idle)
    type Error = anyhow::Error;
    type IdleEvent = ();

    async fn on_start(args: Self::Args, ar: &ActorRef<Self>) -> Result<Self, Self::Error> {
        tracing::info!("MyErrActor (id: {}) on_start called", ar.identity());
        let (fail_on_start, fail_on_idle) = args;
        if fail_on_start {
            return Err(anyhow!("Deliberate failure in on_start"));
        }
        if fail_on_idle {
            // One event, which `on_idle` answers with an error.
            ar.subscribe_idle(futures::stream::once(async {}))?;
        }
        Ok(MyErrActor)
    }

    async fn on_idle(&mut self, _event: (), ar: &ActorWeak<Self>) -> Result<(), Self::Error> {
        tracing::info!("MyErrActor (id: {}) on_idle called", ar.identity());
        Err(anyhow!("Deliberate failure in on_idle"))
    }
}

async fn check_actor_termination(fail_on_start: bool, fail_on_idle: bool) {
    let (actor_ref, join_handle) = spawn_with_options::<MyErrActor>(
        (fail_on_start, fail_on_idle),
        SpawnOptions::new().with_idle(),
    );
    let id = actor_ref.identity();
    if !fail_on_start && !fail_on_idle {
        actor_ref.stop().await;
    }

    match join_handle.await {
        Ok(actor_result) => match actor_result {
            ActorResult::Completed { actor, killed } => {
                tracing::info!(
                    "Actor (id: {}) COMPLETED. Killed: {}. Final state: {:?}",
                    id, killed, actor
                );
            }
            ActorResult::Failed { failure, killed } => {
                tracing::info!(
                    "Actor (id: {}) FAILED. Phase: {}, Killed: {}. Error: {}. State: {:?}",
                    id, failure.phase(), killed, failure.error(), failure.actor()
                );
                if fail_on_start {
                    assert_eq!(failure.phase(), FailurePhase::OnStart);
                    assert!(failure.actor().is_none());
                } else {
                    assert_eq!(failure.phase(), FailurePhase::OnIdle);
                    assert!(failure.actor().is_some());
                }
            }
        },
        Err(join_error) => {
            tracing::info!("Actor (id: {}) task JOIN ERROR: {:?}", id, join_error);
        }
    }
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .init();

    tracing::info!("--- Checking normal completion ---");
    check_actor_termination(false, false).await;
    tracing::info!("--- Checking failure in on_start ---");
    check_actor_termination(true, false).await;
    tracing::info!("--- Checking failure in on_idle ---");
    check_actor_termination(false, true).await;
}
```

This `ActorResult` provides a comprehensive way to understand the termination reason and final state of an actor, which is crucial for supervision strategies and debugging.
