// Copyright 2022 Jeff Kim <hiking90@gmail.com>
// SPDX-License-Identifier: Apache-2.0

use crate::actor_ref::ActorRef;
use crate::{ActorFailure, ActorResult, ActorWeak, ControlSignal, MailboxMessage};
use futures::stream::{BoxStream, SelectAll, StreamExt};
use std::{fmt::Debug, future::Future};
use tokio::sync::mpsc;
use tracing::{debug, error, Instrument};

/// Boxed, dynamically-typed stream of idle events delivered to an actor's [`Actor::on_idle`]
/// handler. Subscriptions are added via [`ActorRef::subscribe_idle`].
pub(crate) type IdleEventStream<T> = BoxStream<'static, <T as Actor>::IdleEvent>;

/// Recovers the typed stream from its form in the idle-subscribe channel
/// (see [`ErasedIdleStream`](crate::ErasedIdleStream)).
///
/// # Panics
///
/// Panics if the box does not hold an `IdleEventStream<T>`. The only writer
/// of an actor's idle-subscribe channel is `ActorRef::<T>::subscribe_idle`
/// for that actor's own `T`, and it boxes exactly this type, so the box read
/// back by actor `T` (or returned to the caller on a failed send) always does.
pub(crate) fn unerase_idle_stream<T: Actor>(stream: crate::ErasedIdleStream) -> IdleEventStream<T> {
    match stream.downcast::<IdleEventStream<T>>() {
        Ok(stream) => *stream,
        Err(_) => idle_stream_type_mismatch(),
    }
}

/// Out of line and non-generic so the panic code is not repeated per actor type.
#[cold]
#[inline(never)]
fn idle_stream_type_mismatch() -> ! {
    panic!("rsactor internal error: an idle-subscribe channel carried a stream of another actor's event type");
}

/// Upper bound on how long the graceful-stop priority drain waits for one more
/// message before concluding the channel is quiet.
///
/// The drain (see the `StopGracefully` arm in [`run_actor_lifecycle`]) must use
/// `recv()` rather than `try_recv()` to observe sends from permits acquired
/// before `close()`, but a bare `recv().await` can suffer a lost wakeup when a
/// racing send is cancelled around `close()` (its briefly-held permit is
/// released without a receiver wake). Under prompt scheduling, one full quiet
/// window with no delivery means no sender is mid-send: a granted permit is
/// pushed synchronously in the same poll of its sender task, so a window that
/// stays quiet has seen every deliverable message. The exception is a sender
/// that holds a granted permit but is stalled past the window (e.g. blocking
/// its worker) — its later push falls back to the best-effort dead-letter
/// drain (see [`discard_queued_messages`]), matching that drain's documented
/// "a send racing past the drain on an already-granted permit is missed"
/// contract. The window is paid at most once per graceful stop, and only when
/// the channel is already quiet or wedged by that race.
const PRIORITY_DRAIN_QUIET_PERIOD: std::time::Duration = std::time::Duration::from_millis(10);

/// Final-shutdown drain: closes every inbound channel and records a
/// receiver-side dead letter for each message that was accepted into a
/// mailbox but will never be processed.
///
/// - `tell`-style envelopes (no reply channel) are silent losses — the sender
///   already observed `Ok` — so each gets a
///   [`DeadLetterReason`](crate::DeadLetterReason)`::DiscardedAtShutdown` record.
/// - `ask` envelopes whose caller is still waiting are skipped: dropping
///   their reply channel wakes the caller, which records its own
///   `ReplyDropped` dead letter — recording here too would double-count.
/// - `ask` envelopes whose reply channel is already **closed** are recorded
///   here: a closed reply receiver proves the asking future is gone (e.g.
///   cancelled by a `select!` drop or an expired `*_with_timeout` deadline
///   after admission), so dropping the reply sender wakes nobody and no
///   caller-side `ReplyDropped` record will ever exist. Note the timeout
///   case has already left a caller-side `Timeout` record, so such a message
///   carries two dead-letter records — one per perspective (caller: no reply
///   in time; receiver: accepted message never processed). A plain
///   cancellation leaves only this receiver-side record.
/// - Queued-but-never-installed idle subscriptions are counted and logged at
///   debug level; the streams' resources are released by the drop itself.
///
/// Uses `try_recv`, not `recv().await`: this runs after the loop has exited,
/// only needs what is buffered, and must not park (see the priority-drain
/// comments for the recv-after-close lost-wakeup hazard). A send racing past
/// the drain on an already-granted permit is missed — recording is
/// best-effort, as documented on `DiscardedAtShutdown`.
fn discard_queued_messages(
    actor_id: crate::Identity,
    receiver: &mut mpsc::Receiver<MailboxMessage>,
    priority_receiver: Option<&mut mpsc::Receiver<MailboxMessage>>,
    idle_subscribe_receiver: Option<&mut mpsc::Receiver<crate::ErasedIdleStream>>,
) {
    fn drain_one(
        actor_id: crate::Identity,
        rx: &mut mpsc::Receiver<MailboxMessage>,
        tell_op: crate::Operation,
        ask_op: crate::Operation,
    ) {
        rx.close();
        while let Ok(msg) = rx.try_recv() {
            if let MailboxMessage::Envelope {
                payload,
                reply_channel,
                ..
            } = msg
            {
                let operation = match &reply_channel {
                    None => Some(tell_op),
                    Some(tx) if tx.is_closed() => Some(ask_op),
                    Some(_) => None,
                };
                if let Some(operation) = operation {
                    crate::dead_letter::record_erased(
                        actor_id,
                        crate::dead_letter::DeadLetterReason::DiscardedAtShutdown,
                        operation,
                        payload.message_type_name(),
                    );
                }
            }
        }
    }

    drain_one(
        actor_id,
        receiver,
        crate::Operation::Tell,
        crate::Operation::Ask,
    );
    if let Some(rx) = priority_receiver {
        drain_one(
            actor_id,
            rx,
            crate::Operation::TellPriority,
            crate::Operation::AskPriority,
        );
    }
    if let Some(rx) = idle_subscribe_receiver {
        rx.close();
        let mut dropped = 0usize;
        while rx.try_recv().is_ok() {
            dropped += 1;
        }
        if dropped > 0 {
            debug!("Actor {actor_id} dropped {dropped} idle subscription(s) queued at shutdown");
        }
    }
}

/// Owns every inbound channel receiver for the lifetime of the actor task and
/// runs the final-shutdown drain ([`discard_queued_messages`]) when dropped.
///
/// Drop-based so the drain runs on **every** exit from
/// [`run_actor_lifecycle`]: the normal control-flow returns, but also a panic
/// unwinding out of a message handler or lifecycle hook, and outright task
/// cancellation (`JoinHandle::abort`, runtime shutdown) dropping the future
/// at an `.await`. `spawn_with_options` builds the guard before it spawns the
/// task and passes it in as an argument, so a task cancelled before its first
/// poll drops the guard with the unresumed future and still drains. Without
/// the guard those abnormal exits dropped the buffered envelopes silently —
/// violating the `DiscardedAtShutdown`
/// guarantee that accepted-but-unprocessed `tell` messages leave a
/// receiver-side dead-letter record (their senders already observed `Ok`).
///
/// On the unwind path it also emits the only runtime record that names the
/// actor whose task is ending by a panic: the standard panic hook prints the
/// thread and location, not the actor, and does not go through `tracing`.
pub(crate) struct LifecycleChannels {
    actor_id: crate::Identity,
    receiver: mpsc::Receiver<MailboxMessage>,
    priority_receiver: Option<mpsc::Receiver<MailboxMessage>>,
    terminate_receiver: mpsc::Receiver<ControlSignal>,
    idle_subscribe_receiver: Option<mpsc::Receiver<crate::ErasedIdleStream>>,
}

impl LifecycleChannels {
    pub(crate) fn new(
        actor_id: crate::Identity,
        receiver: mpsc::Receiver<MailboxMessage>,
        priority_receiver: Option<mpsc::Receiver<MailboxMessage>>,
        terminate_receiver: mpsc::Receiver<ControlSignal>,
        idle_subscribe_receiver: Option<mpsc::Receiver<crate::ErasedIdleStream>>,
    ) -> Self {
        #[cfg(test)]
        GUARDS_BUILT.with(|n| n.set(n.get() + 1));
        LifecycleChannels {
            actor_id,
            receiver,
            priority_receiver,
            terminate_receiver,
            idle_subscribe_receiver,
        }
    }
}

// Guards built on the current thread. Unit tests read it to check the order of
// the steps in `spawn_with_options`; it is not compiled outside `cfg(test)`.
#[cfg(test)]
thread_local! {
    static GUARDS_BUILT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Drop for LifecycleChannels {
    fn drop(&mut self) {
        // Closing the terminate channel signals shutdown completion to
        // observers; the drain then records dead letters for everything that
        // was accepted but never processed.
        self.terminate_receiver.close();
        let mut drain = std::panic::AssertUnwindSafe(|| {
            discard_queued_messages(
                self.actor_id,
                &mut self.receiver,
                self.priority_receiver.as_mut(),
                self.idle_subscribe_receiver.as_mut(),
            )
        });
        if std::thread::panicking() {
            // Name the actor. `thread::panicking()` is true for any unwind in
            // progress on the thread dropping this task — including a
            // current-thread runtime dropped while some other panic unwinds,
            // which drops every live actor task on that thread (a multi-thread
            // runtime drops its tasks on its worker threads, which are not
            // unwinding) — so the record says the task is ending during an
            // unwind, not that this actor's own code panicked. Under `panic = "abort"` there is
            // no unwind, this Drop never runs, and nothing is recorded.
            //
            // Both the record and the drain call into the global tracing
            // subscriber, which is user code that may itself panic. A second
            // panic escaping this Drop would abort the process, so each gets
            // its own catch_unwind: a subscriber that panics on this record
            // must not skip the drain below, and the original panic still
            // surfaces through the JoinHandle.
            let actor_id = self.actor_id;
            let _ = std::panic::catch_unwind(|| {
                error!(
                    "Actor {actor_id} task is ending during a panic unwind; \
                     queued messages are discarded"
                );
            });
            let _ = std::panic::catch_unwind(drain);
        } else {
            drain.0();
        }
    }
}

/// Wrap a future with CURRENT_ACTOR scope and await it.
/// Used for on_start, message handler, on_stop.
macro_rules! run_with_actor_scope {
    ($actor_id:expr, $fut:expr) => {{
        #[cfg(feature = "deadlock-detection")]
        {
            crate::CURRENT_ACTOR.scope($actor_id, $fut).await
        }
        #[cfg(not(feature = "deadlock-detection"))]
        {
            $fut.await
        }
    }};
}

/// Process a single Envelope from any of the message-receiving paths
/// (regular mailbox, priority mailbox, or stop-time priority drain).
///
/// Centralizes the tracing span, optional metrics recording, and dispatch
/// boilerplate so the three call sites stay in sync.
macro_rules! process_envelope {
    (
        actor_id = $actor_id:expr,
        actor = $actor:expr,
        payload = $payload:expr,
        reply_channel = $reply_channel:expr,
        actor_ref = $actor_ref:expr,
        span_name = $span_name:literal,
        record = $record_fn:ident,
        metrics = $metrics:ident $(,)?
    ) => {{
        #[cfg(feature = "tracing")]
        let msg_span = tracing::debug_span!($span_name);
        #[cfg(not(feature = "tracing"))]
        let msg_span = tracing::Span::none();

        #[cfg(feature = "tracing")]
        let start_time = std::time::Instant::now();

        // Metrics are recorded through `$metrics`, the runtime loop's own
        // `Arc<MetricsCollector>`, not through `$actor_ref`: `$actor_ref` is
        // moved into handle_message below, and every ActorRef of an actor
        // shares that one collector, so borrowing the loop's handle avoids an
        // Arc clone (atomic increment + decrement) per message.
        #[cfg(feature = "metrics")]
        let metrics_start = std::time::Instant::now();

        run_with_actor_scope!(
            $actor_id,
            $payload
                .handle_message(&mut $actor, $actor_ref, $reply_channel)
                .instrument(msg_span)
        );

        // Recorded only after the handler future returned normally. A panic
        // unwinds past this point and a cancellation (JoinHandle::abort, runtime
        // shutdown) drops the future at an `.await` before reaching it, so
        // neither inflates the documented "successfully processed" counters —
        // an RAII guard recorded cancelled messages as successes.
        #[cfg(feature = "metrics")]
        $metrics.$record_fn(metrics_start.elapsed());

        #[cfg(feature = "tracing")]
        debug!(
            "Actor {} processed {} in {:?}",
            $actor_id,
            $span_name,
            start_time.elapsed()
        );
    }};
}

/// Defines the behavior of an actor.
///
/// Actors are fundamental units of computation that communicate by exchanging messages.
/// Each actor has its own state and processes messages sequentially.
///
/// # Error Handling
///
/// Actor lifecycle methods ([`on_start`](Actor::on_start), [`on_idle`](Actor::on_idle), [`on_stop`](Actor::on_stop)) can return errors. How these errors
/// are handled depends on when they occur:
///
/// 1. Errors in [`on_start`](Actor::on_start): The actor fails to initialize. The error is captured in
///    [`ActorResult::Failed`](crate::ActorResult::Failed) as
///    [`ActorFailure::OnStart`](crate::ActorFailure::OnStart) — no actor instance exists.
///
/// 2. Errors in [`on_idle`](Actor::on_idle): The actor terminates during runtime. The error is captured in
///    [`ActorResult::Failed`](crate::ActorResult::Failed) as
///    [`ActorFailure::OnIdle`](crate::ActorFailure::OnIdle), carrying the actor instance.
///    If the cleanup [`on_stop`](Actor::on_stop) that follows also fails, the result is
///    [`ActorFailure::OnIdleThenOnStop`](crate::ActorFailure::OnIdleThenOnStop) instead;
///    the second error is available via
///    [`stop_error`](crate::ActorFailure::stop_error).
///
/// 3. Errors in [`on_stop`](Actor::on_stop): The actor fails during cleanup. The error is captured in
///    [`ActorResult::Failed`](crate::ActorResult::Failed) as
///    [`ActorFailure::OnStop`](crate::ActorFailure::OnStop), carrying the actor instance.
///
/// When awaiting the completion of an actor, check the [`ActorResult`] to determine
/// the outcome and access any errors:
///
/// - Use methods like [`is_failed`](crate::ActorResult::is_failed),
///   [`is_runtime_failed`](crate::ActorResult::is_runtime_failed), etc. to identify the error type
/// - Access the error via [`error`](crate::ActorResult::error) or
///   [`into_error`](crate::ActorResult::into_error) to retrieve error details
/// - If the actor instance is available ([`has_actor`](crate::ActorResult::has_actor) returns true),
///   you can recover it using [`actor`](crate::ActorResult::actor) or
///   [`into_actor`](crate::ActorResult::into_actor) for further processing
///
/// ## Panics
///
/// A panic is not converted into an [`ActorResult`]. A panic in
/// [`on_start`](Actor::on_start), a message handler, [`on_idle`](Actor::on_idle)
/// or [`on_stop`](Actor::on_stop) unwinds out of the actor task, and the
/// `JoinHandle` resolves to `Err(JoinError)` with `is_panic() == true`;
/// [`JoinError::into_panic`](tokio::task::JoinError::into_panic) returns the
/// payload. During that unwind:
///
/// - [`on_stop`](Actor::on_stop) is not called. The actor struct, once
///   `on_start` has returned it, is dropped, so cleanup that must always
///   happen belongs in its `Drop` impl.
/// - `tell` messages still queued are recorded as dead letters with reason
///   `DiscardedAtShutdown`.
/// - An `ask` whose handler panicked, or that was still queued, fails with
///   [`Error::Receive`](crate::Error::Receive).
/// - The runtime emits one `error!` record naming the actor.
///
/// Under `panic = "abort"` the process ends at the panic and none of this runs.
///
/// Implementors of this trait must also be `Send + 'static`.
pub trait Actor: Sized + Send + 'static {
    /// Type for arguments passed to [`on_start`](Actor::on_start) for actor initialization.
    /// This type provides the necessary data to create an instance of the actor.
    type Args: Send;
    /// The error type that can be returned by the actor's lifecycle methods.
    /// Used in [`on_start`](Actor::on_start), [`on_idle`](Actor::on_idle), and [`on_stop`](Actor::on_stop).
    ///
    /// Requires `Display` (in addition to `Debug`) so a failure surfaced through
    /// [`ActorResult`](crate::ActorResult) renders as a human-readable message
    /// (`{}`) instead of only the `{:?}` debug form. `std::error::Error` is
    /// intentionally *not* required, so plain types like `String` stay usable.
    type Error: Send + std::fmt::Display + Debug;
    /// Event type carried by streams subscribed via
    /// [`ActorRef::subscribe_idle`](crate::actor_ref::ActorRef::subscribe_idle) and dispatched
    /// to [`on_idle`](Actor::on_idle).
    ///
    /// Actors that never subscribe an idle stream should set this to `()`. The
    /// `#[derive(Actor)]` macro fills this in automatically. When implementing
    /// [`Actor`] manually, declare it explicitly:
    ///
    /// ```rust,ignore
    /// impl Actor for MyActor {
    ///     type Args = ();
    ///     type Error = anyhow::Error;
    ///     type IdleEvent = ();
    ///     // ...
    /// }
    /// ```
    type IdleEvent: Send + 'static;

    /// Mailbox capacity this actor type asks for, used when the spawn call does
    /// not pass one explicitly.
    ///
    /// The capacity that suits an actor follows from its message profile —
    /// burst size, handler duration, whether senders can afford to wait at
    /// admission — which is a property of the actor, not of the call site that
    /// happens to spawn it. Declaring it here keeps the number and its
    /// rationale next to the [`on_start`](Actor::on_start) it belongs to
    /// instead of at a `spawn` in `main`.
    ///
    /// # Resolution order
    ///
    /// The first of these that is set wins:
    ///
    /// 1. [`SpawnOptions::mailbox_capacity`](crate::SpawnOptions::mailbox_capacity)
    ///    or [`spawn_with_mailbox_capacity`](crate::spawn_with_mailbox_capacity)
    ///    — an explicit decision at the spawn site
    /// 2. `Self::MAILBOX_CAPACITY` — this constant
    /// 3. [`set_default_mailbox_capacity`](crate::set_default_mailbox_capacity)
    ///    — the process-wide default, if one was installed
    /// 4. [`DEFAULT_MAILBOX_CAPACITY`](crate::DEFAULT_MAILBOX_CAPACITY) (32)
    ///
    /// `None` (the default) means this actor type expresses no preference and
    /// defers to steps 3 and 4. It is distinct from `Some(32)`: an actor that
    /// deliberately asks for 32 keeps it even when a process-wide default of
    /// 1024 is installed.
    ///
    /// # Example
    ///
    /// ```rust
    /// # use rsactor::{Actor, ActorRef};
    /// # struct Orchestrator;
    /// impl Actor for Orchestrator {
    ///     type Args = ();
    ///     type Error = std::convert::Infallible;
    ///     type IdleEvent = ();
    ///
    ///     // Boot fans out ~50 unit-start requests before the first handler
    ///     // returns; a smaller mailbox would park the sender mid-fan-out.
    ///     const MAILBOX_CAPACITY: Option<usize> = Some(64);
    ///
    ///     async fn on_start(_: Self::Args, _: &ActorRef<Self>) -> Result<Self, Self::Error> {
    ///         Ok(Orchestrator)
    ///     }
    /// }
    /// ```
    ///
    /// # Panics
    ///
    /// `Some(0)` panics at spawn time, like a zero capacity passed at the
    /// spawn site. So does a value above [`tokio::sync::Semaphore::MAX_PERMITS`],
    /// the largest capacity a Tokio mpsc channel accepts.
    /// The check is a runtime assert rather than a compile-time one: a
    /// compile-time check on a trait constant is a post-monomorphization
    /// const error, which `cargo check` does not report — it would surface
    /// only in `cargo build`.
    const MAILBOX_CAPACITY: Option<usize> = None;

    /// Called when the actor is started. This is required for actor creation.
    ///
    /// This method is the initialization point for an actor and a fundamental part of the actor model design.
    /// Unlike traditional object construction, the actor's instance is created within this asynchronous method,
    /// allowing for complex initialization that may require awaiting resources. This method is called by
    /// [`spawn`](crate::spawn), [`spawn_with_mailbox_capacity`](crate::spawn_with_mailbox_capacity),
    /// or [`spawn_with_options`](crate::spawn_with_options).
    ///
    /// # Actor State Initialization
    ///
    /// In the actor model, each actor encapsulates its own state. Creating the actor inside `on_start`
    /// ensures that:
    ///
    /// - The actor's state is always valid before it begins processing messages
    /// - The need for `Option<T>` fields is minimized, as state can be fully initialized
    /// - Asynchronous resources (like database connections) can be acquired during initialization
    /// - Initialization failures can be cleanly handled before the actor enters the message processing phase
    ///
    /// # Parameters
    ///
    /// - `args`: Initialization data (of type `Self::Args`) provided when the actor is spawned
    /// - `actor_ref`: A reference to the actor's own [`ActorRef`](crate::actor_ref::ActorRef) —
    ///   useful for handing to child actors that need a handle back to this one, or for
    ///   subscribing idle streams. **Do not store a strong clone of it in the actor's own
    ///   state.** The runtime task owns the actor instance, so an instance that owns a
    ///   strong self-reference forms a permanent keep-alive cycle: the ref-drop shutdown
    ///   documented on [`on_stop`](Actor::on_stop) can never fire, `on_stop` never runs,
    ///   the `JoinHandle` never resolves, and once every external ref is dropped there is
    ///   no handle left to call `stop()`/`kill()` with — the actor task leaks for the life
    ///   of the runtime. For self-reference, store
    ///   [`ActorRef::downgrade(actor_ref)`](crate::actor_ref::ActorRef::downgrade) (an
    ///   [`ActorWeak`](crate::ActorWeak)) and upgrade per use — the same rule documented on
    ///   [`subscribe_idle`](crate::ActorRef::subscribe_idle) for captured streams
    ///
    /// # Returns
    ///
    /// - `Ok(Self)`: A fully initialized actor instance
    /// - `Err(Self::Error)`: If initialization fails
    ///
    /// If this method returns an error, the actor will not be created, and the error
    /// will be captured in the [`ActorResult`](crate::ActorResult) with
    /// [`FailurePhase::OnStart`](crate::FailurePhase::OnStart).
    ///
    /// # Example
    ///
    /// ```rust,no_run
    /// use rsactor::{Actor, ActorRef, Message, spawn, ActorResult};
    /// use std::time::Duration;
    /// use anyhow::Result;
    ///
    /// // Simple actor that holds a name
    /// #[derive(Debug)]
    /// struct SimpleActor {
    ///     name: String,
    /// }
    ///
    /// // Implement Actor trait with focus on on_start
    /// impl Actor for SimpleActor {
    ///     type Args = String; // Name parameter
    ///     type Error = anyhow::Error;
    ///     type IdleEvent = ();
    ///
    ///     async fn on_start(name: Self::Args, actor_ref: &ActorRef<Self>) -> Result<Self, Self::Error> {
    ///         // Create and return the actor instance
    ///         Ok(Self { name })
    ///     }
    /// }
    ///
    /// // Main function showing the basic lifecycle
    /// #[tokio::main]
    /// async fn main() -> Result<()> {
    ///     // Spawn the actor with a name argument using the [`spawn`](crate::spawn) function
    ///     let (actor_ref, join_handle) = spawn::<SimpleActor>("MyActor".to_string());
    ///
    ///     // Gracefully stop the actor using [`stop`](crate::actor_ref::ActorRef::stop)
    ///     actor_ref.stop().await;
    ///
    ///     // Wait for the actor to complete and get its final state
    ///     // The JoinHandle returns an [`ActorResult`](crate::ActorResult) enum
    ///     match join_handle.await? {
    ///         ActorResult::Completed { actor, killed } => {
    ///             println!("Actor '{}' completed. Killed: {}", actor.name, killed);
    ///             // The `actor` field contains the final actor instance
    ///             // The `killed` flag indicates whether the actor was stopped or killed
    ///         }
    ///         ActorResult::Failed { failure, .. } => {
    ///             println!("Actor failed in phase {:?}: {}", failure.phase(), failure.error());
    ///             // `failure.phase()` indicates which lifecycle method caused the failure
    ///             // See [`FailurePhase`](crate::FailurePhase) enum for possible values
    ///         }
    ///     }
    ///
    ///     Ok(())
    /// }
    /// ```
    fn on_start(
        args: Self::Args,
        actor_ref: &ActorRef<Self>,
    ) -> impl Future<Output = std::result::Result<Self, Self::Error>> + Send;

    /// Handler invoked for each event yielded by streams subscribed via
    /// [`ActorRef::subscribe_idle`](crate::actor_ref::ActorRef::subscribe_idle).
    ///
    /// The runtime owns a [`SelectAll`](futures::stream::SelectAll) of every subscribed
    /// stream and polls it as one branch of its `select!` loop. When any stream yields an
    /// event, `on_idle` is called with `&mut self` and full mutable access to actor state —
    /// no concurrent borrow with message handlers, no surprise cancellation of work in
    /// progress. A returned `Err` terminates the actor with
    /// [`FailurePhase::OnIdle`](crate::FailurePhase::OnIdle).
    ///
    /// # Why a stream — not a free-form async block
    ///
    /// In rsActor 0.15 and earlier, idle work was expressed via `on_run`, an async method the
    /// runtime called repeatedly inside `select!`. Each iteration produced a *new* future, so
    /// any timing or async state created inside `on_run` (e.g. a raw `tokio::time::sleep`)
    /// was dropped whenever a message arrived — a 1-second sleep that races with frequent
    /// messages may never fire.
    ///
    /// Subscription-based idle events move the timing/event state out of the cancellable
    /// future and into a [`Stream`](futures::Stream) owned by the runtime. Stream
    /// implementations like [`IntervalStream`](https://docs.rs/tokio-stream) are
    /// cancel-safe by construction: even when the surrounding `select!` arm is cancelled,
    /// the stream's internal schedule survives across iterations.
    ///
    /// # Priority relative to messages
    ///
    /// The runtime's `select!` is `biased` with this order: terminate signal, priority
    /// mailbox, new subscriptions, regular mailbox, idle events. Idle events therefore
    /// have *lower* priority than messages — high message throughput can starve idle
    /// processing. This mirrors the previous `on_run` semantics. If you need strict
    /// fairness, send self-tells from a separate task instead.
    ///
    /// # Common patterns
    ///
    /// **Periodic tick:** subscribe an [`IntervalStream`](https://docs.rs/tokio-stream)
    /// in `on_start` and react in `on_idle`.
    ///
    /// ```rust,no_run
    /// # use rsactor::{Actor, ActorRef, ActorWeak};
    /// # use anyhow::Result;
    /// # use std::time::Duration;
    /// # use futures::stream::StreamExt;
    /// # struct MyActor { ticks: u32 }
    /// # impl Actor for MyActor {
    /// # type Args = ();
    /// # type Error = anyhow::Error;
    /// # type IdleEvent = ();
    /// # async fn on_start(_: (), actor_ref: &ActorRef<Self>) -> Result<Self, Self::Error> {
    /// #     // pseudo-code: wrap a tokio::time::Interval as a stream and subscribe
    /// #     // actor_ref.subscribe_idle(IntervalStream::new(...).map(|_| ()))?;
    /// #     Ok(MyActor { ticks: 0 })
    /// # }
    /// async fn on_idle(&mut self, _: (), actor_weak: &ActorWeak<Self>) -> Result<(), Self::Error> {
    ///     self.ticks += 1;
    ///     println!("tick {} on actor {}", self.ticks, actor_weak.identity());
    ///     Ok(())
    /// }
    /// # }
    /// ```
    ///
    /// **Dynamic subscription:** add a new idle source from a message handler.
    ///
    /// ```rust,ignore
    /// async fn handle_start_sensor(&mut self, _: StartSensor, actor_ref: &ActorRef<Self>) {
    ///     actor_ref
    ///         .subscribe_idle(self.sensor.events().map(MyEvent::SensorTick))
    ///         .ok();
    /// }
    /// ```
    ///
    /// # Opt-in
    ///
    /// `on_idle` is **only driven when the actor is spawned with the idle channel enabled**
    /// via [`SpawnOptions::with_idle`](crate::SpawnOptions::with_idle). The channel is off by
    /// default so that actors which never use idle events do not pay for an extra always-active
    /// branch in the runtime's `select!` loop. Without it,
    /// [`subscribe_idle`](crate::ActorRef::subscribe_idle) fails with an
    /// [`IdleSubscribeError`](crate::IdleSubscribeError) carrying
    /// [`Error::IdleChannelNotEnabled`](crate::Error::IdleChannelNotEnabled) and this method is
    /// never called.
    ///
    /// # Default implementation
    ///
    /// The default returns `Ok(())` immediately. Actors that never subscribe an idle stream
    /// can leave this unimplemented and set `type IdleEvent = ();`.
    #[allow(unused_variables)]
    fn on_idle(
        &mut self,
        event: Self::IdleEvent,
        actor_weak: &ActorWeak<Self>,
    ) -> impl Future<Output = std::result::Result<(), Self::Error>> + Send {
        async { Ok(()) }
    }

    /// Called when the actor is about to stop. This allows the actor to perform cleanup tasks.
    ///
    /// This method is called when the actor is stopping, including:
    /// - Explicit stop via [`ActorRef::stop`](crate::actor_ref::ActorRef::stop) (graceful termination)
    /// - Explicit kill via [`ActorRef::kill`](crate::actor_ref::ActorRef::kill) (immediate termination)
    /// - Implicit shutdown when every strong [`ActorRef`](crate::actor_ref::ActorRef) has been
    ///   dropped (treated as graceful termination, so `killed = false`)
    /// - Cleanup after an [`on_idle`](Actor::on_idle) error
    ///
    /// It is **not** called when the actor task unwinds out of a message handler or
    /// lifecycle hook (a panic), nor when the task itself is cancelled
    /// ([`JoinHandle::abort`](tokio::task::JoinHandle::abort), runtime shutdown) and the
    /// future is dropped at an `.await`. On the panic path the runtime logs one
    /// `error!` record naming the actor; see [Panics](Actor#panics).
    ///
    /// A **message** handler that merely *returns* `Err` does **not** terminate the
    /// actor: the error is surfaced through the `ask` reply, or through
    /// [`Message::on_tell_result`](crate::Message::on_tell_result) for a `tell`, and the
    /// runtime loop continues to the next message — so `on_stop` still runs at the
    /// eventual stop/kill. This does **not** extend to
    /// [`on_idle`](Actor::on_idle), whose `Err` does stop the actor (and then runs
    /// `on_stop`, reported as [`FailurePhase::OnIdle`](crate::FailurePhase::OnIdle), or as
    /// [`FailurePhase::OnIdleThenOnStop`](crate::FailurePhase::OnIdleThenOnStop) if that
    /// `on_stop` also fails).
    ///
    /// The result of this method affects the final [`ActorResult`](crate::ActorResult) returned when awaiting the join handle.
    ///
    /// The `killed` parameter indicates how the actor is being stopped:
    /// - `killed = false`: The actor is stopping gracefully (via `stop()` call)
    /// - `killed = true`: The actor is being forcefully terminated (via `kill()` call)
    ///
    /// Cleanup operations that should be performed regardless of how the actor terminates
    /// should be implemented as a `Drop` implementation on the actor struct instead.
    ///
    /// # Example
    /// ```rust,no_run
    /// # use rsactor::{Actor, ActorRef, ActorWeak, Result};
    /// # use std::time::Duration;
    /// # struct MyActor { /* ... */ }
    /// # impl Actor for MyActor {
    /// #     type Args = ();
    /// #     type Error = anyhow::Error;
    /// #     type IdleEvent = ();
    /// #     async fn on_start(_: (), _: &ActorRef<Self>) -> std::result::Result<Self, Self::Error> {
    /// #         Ok(MyActor { /* ... */ })
    /// #     }
    /// async fn on_stop(&mut self, actor_weak: &ActorWeak<Self>, killed: bool) -> std::result::Result<(), Self::Error> {
    ///     if killed {
    ///         println!("Actor {} is being forcefully terminated, performing minimal cleanup", actor_weak.identity());
    ///         // Perform minimal, fast cleanup
    ///     } else {
    ///         println!("Actor {} is gracefully shutting down, performing full cleanup", actor_weak.identity());
    ///         // Perform thorough cleanup
    ///     }
    ///     Ok(())
    /// }
    /// # }
    /// ```
    ///
    /// The [`identity`](crate::actor_ref::ActorRef::identity) method provides a unique identifier for the actor.
    ///
    /// For a complete lifecycle example, see the example in [`on_start`](Actor::on_start) that demonstrates
    /// actor creation with [`spawn`](crate::spawn), graceful termination with [`stop`](crate::actor_ref::ActorRef::stop),
    /// and handling the [`ActorResult`](crate::ActorResult) from the join handle.
    #[allow(unused_variables)]
    fn on_stop(
        &mut self,
        actor_weak: &ActorWeak<Self>,
        killed: bool,
    ) -> impl Future<Output = std::result::Result<(), Self::Error>> + Send {
        // Default implementation does nothing on stop.
        // Override this method in your actor if you need to perform cleanup.
        async { Ok(()) }
    }
}

/// A trait for messages that an actor can handle, defining the reply type.
///
/// An actor struct implements this trait for each specific message type it can process.
/// Messages are sent to actors using methods like [`tell`](crate::actor_ref::ActorRef::tell),
/// [`ask`](crate::actor_ref::ActorRef::ask), or their variants.
pub trait Message<T: Send + 'static>: Actor {
    /// The type of the reply that will be sent back to the caller.
    type Reply: Send + 'static;

    /// Handles the incoming message and produces a reply.
    ///
    /// The `actor_ref` parameter is a reference to the actor's own [`ActorRef`].
    /// This is an asynchronous method where the actor's business logic for
    /// processing the message `T` resides.
    ///
    /// This method is called by the actor system when a message is received via
    /// [`tell`](crate::actor_ref::ActorRef::tell), [`ask`](crate::actor_ref::ActorRef::ask),
    /// or their variants.
    fn handle(
        &mut self,
        msg: T,
        actor_ref: &ActorRef<Self>,
    ) -> impl Future<Output = Self::Reply> + Send;

    /// Called after a `tell()` message handler completes.
    ///
    /// This hook allows inspecting the handler's return value for fire-and-forget messages.
    /// For `ask()` calls, this method is NOT invoked — the caller receives the result directly.
    ///
    /// # Design decisions
    ///
    /// This hook is designed as a **synchronous, stateless logging hook**:
    /// - **No `&self`**: The actor's mutable state is not accessible. This prevents
    ///   side effects and keeps the hook purely observational.
    /// - **Not `async`**: Asynchronous operations (e.g., sending messages to other actors)
    ///   are intentionally excluded to avoid hidden control flow in fire-and-forget paths.
    /// - These constraints may be relaxed in future versions if use cases arise.
    ///
    /// The default implementation does nothing. When using the `#[handler]` macro with a
    /// `Result<T, E>` return type (where `E: Display`), an override is automatically
    /// generated that logs errors via `tracing::error!`.
    ///
    /// # `Display` bound enforcement
    ///
    /// The generated `tracing::error!("...: {}", e)` implicitly requires `E: Display`.
    /// Since `E` is embedded inside `Self::Reply = Result<T, E>`, a `where E: Display`
    /// clause cannot be added directly on a trait method override. In the
    /// `#[handler(result)]` + type alias case, the proc macro cannot know the concrete
    /// `E` type at all, making an explicit bound fundamentally impossible.
    ///
    /// Therefore, implicit enforcement via the `{}` format specifier is adopted.
    /// If `E` does not implement `Display`, the compiler emits
    /// `` `MyError` doesn't implement `std::fmt::Display` ``
    /// which is clear enough for the user to diagnose immediately.
    ///
    /// # Automatic generation
    ///
    /// The `#[handler]` macro generates an override when:
    /// - The return type is syntactically `Result<T, E>` (auto-detected)
    /// - The attribute `#[handler(result)]` is explicitly specified
    ///
    /// Use `#[handler(no_log)]` to suppress automatic generation.
    ///
    /// # Manual override
    ///
    /// For manual `Message` trait implementations, override this method directly:
    ///
    /// ```rust,ignore
    /// fn on_tell_result(result: &Self::Reply, actor_ref: &ActorRef<Self>) {
    ///     if let Err(ref e) = result {
    ///         tracing::error!(actor = %actor_ref.identity(), "error: {}", e);
    ///     }
    /// }
    /// ```
    fn on_tell_result(_result: &Self::Reply, _actor_ref: &ActorRef<Self>) {
        // default: do nothing
    }
}

/// Executes the complete lifecycle of an actor within its spawned task.
///
/// This function is the core runtime for an actor, handling the entire lifecycle from
/// initialization through message processing to termination. It orchestrates:
///
/// 1. **Initialization**: Calls `on_start` to create the actor instance
/// 2. **Runtime Loop**: Concurrently handles messages and dispatches idle events to `on_idle`
/// 3. **Termination**: Manages graceful/forceful shutdown and calls `on_stop`
///
/// # Arguments
///
/// * `args` - Initialization arguments passed to the actor's `on_start` method
/// * `actor_ref` - Strong reference to the actor (dropped after initialization)
/// * `chans` - Drain guard owning every inbound receiver (regular, optional
///   priority, terminate, optional idle-subscribe). Built by
///   `spawn_with_options` before `tokio::spawn`, so it drains even when the
///   task is cancelled before its first poll; see [`LifecycleChannels`].
///
/// # Returns
///
/// Returns an `ActorResult<T>` indicating the final state of the actor:
/// - `ActorResult::Completed` if the actor terminated normally
/// - `ActorResult::Failed` if an error occurred during any lifecycle phase
///
/// # Lifecycle Flow
///
/// ```text
/// ┌─────────────┐    ┌─────────────┐    ┌─────────────┐
/// │  on_start   │───▶│   Runtime   │───▶│   on_stop   │
/// │ (create)    │    │   Loop      │    │ (cleanup)   │
/// └─────────────┘    └─────────────┘    └─────────────┘
///                           │
///                           ▼
///                    ┌─────────────┐
///                    │ Message     │
///                    │ Processing  │
///                    │ + on_idle   │
///                    └─────────────┘
/// ```
#[cfg_attr(feature = "tracing", tracing::instrument(
    level = "debug",
    name = "actor_lifecycle",
    fields(
        actor_id = %actor_ref.identity(),
        actor_type = %std::any::type_name::<T>()
    ),
    skip_all
))]
pub(crate) async fn run_actor_lifecycle<T: Actor>(
    args: T::Args,
    actor_ref: ActorRef<T>,
    mut chans: LifecycleChannels,
) -> ActorResult<T> {
    // The subscribe channel is `None` when the actor was spawned without
    // `SpawnOptions::with_idle()` — its select arm then resolves to `pending()`
    // and costs nothing. When present, it mirrors the priority-channel
    // close-detection pattern: once all strong senders drop and `recv()`
    // returns None, it is replaced with `None` so the arm becomes pending and
    // does not busy-loop. Normal shutdown still propagates via the mailbox arm.
    let actor_id = actor_ref.identity();

    // The receivers live inside the drop guard `chans`, so the shutdown
    // drain runs on every exit — normal returns, handler panics, and task
    // cancellation alike. No explicit drain calls are needed (or present) on
    // the return paths below.

    #[cfg(feature = "tracing")]
    let on_start_span = tracing::debug_span!("actor_on_start");
    #[cfg(not(feature = "tracing"))]
    let on_start_span = tracing::Span::none();

    let mut actor = match run_with_actor_scope!(
        actor_id,
        T::on_start(args, &actor_ref).instrument(on_start_span)
    ) {
        Ok(actor) => {
            debug!("Actor {actor_id} on_start completed successfully.");
            actor
        }
        Err(e) => {
            error!("Actor {actor_id} on_start failed: {e}");
            return ActorResult::Failed {
                failure: ActorFailure::OnStart { error: e },
                killed: false,
            };
        }
    };

    // Anchor the metrics uptime baseline to on_start completion (the actor_ref
    // strong reference is still held here; it is dropped just below).
    #[cfg(feature = "metrics")]
    actor_ref.inner.metrics.mark_started();

    debug!("Actor {actor_id} runtime starting - entering main processing loop.");

    let actor_weak = ActorRef::downgrade(&actor_ref);
    // Keep the collector reachable for the rest of the loop: the strong
    // actor_ref is dropped next, and both the message branches
    // (`process_envelope!`) and the idle branch record through this handle.
    #[cfg(feature = "metrics")]
    let metrics = actor_ref.inner.metrics.clone();
    drop(actor_ref); // Drop the strong reference to allow graceful shutdown detection

    let mut killed = false;

    // Aggregates every stream registered via `ActorRef::subscribe_idle`. New
    // streams arrive on `idle_subscribe_receiver`; completed streams are removed
    // automatically by `SelectAll`. The branch below carries an
    // `if !idle_streams.is_empty()` guard as an optimization: without it,
    // `SelectAll::next()` on an empty set resolves to `Poll::Ready(None)`
    // immediately, the `Some(event)` pattern fails to match, and `select!`
    // disables that branch for the remainder of the call — one wasted poll per
    // loop iteration (not a busy-loop). The guard skips even that poll.
    let mut idle_streams: SelectAll<IdleEventStream<T>> = SelectAll::new();

    // Drain any subscriptions queued during `on_start`. The subscribe arm in
    // the main loop would install them one per select! iteration; doing this
    // synchronously up front means the very first iteration can already
    // service idle events and avoids N round-trips through the select! when
    // `on_start` calls `subscribe_idle` N times.
    if let Some(rx) = chans.idle_subscribe_receiver.as_mut() {
        while let Ok(stream) = rx.try_recv() {
            idle_streams.push(unerase_idle_stream::<T>(stream));
        }
    }

    // Main actor processing loop. The `tokio::select!` is `biased` with this
    // priority order: termination signals → priority mailbox → new idle
    // subscriptions → regular mailbox → idle events.
    loop {
        tokio::select! {
            // Handle termination signals with highest priority using biased selection
            // This ensures that termination requests are processed immediately when available
            biased;

            maybe_terminate = chans.terminate_receiver.recv() => {
                match maybe_terminate {
                    Some(_) => {
                        // Explicit kill() was called. Any messages still queued in
                        // the regular and priority mailboxes are intentionally
                        // discarded — kill() means "do not process anything else".
                        debug!("Actor termination via kill() method");
                        killed = true;
                    }
                    None => {
                        // All actor_ref instances were dropped
                        debug!("Actor termination due to all actor_ref instances being dropped");
                        killed = false;
                    }
                }

                // No further idle subscriptions will be installed: close the
                // subscribe channel now so concurrent subscribe_idle calls fail
                // fast with Error::Send instead of returning Ok for a stream
                // that would be silently discarded. (A call racing this close
                // can still slip through; the shutdown drain logs those.)
                if let Some(rx) = chans.idle_subscribe_receiver.as_mut() {
                    rx.close();
                }

                // Call on_stop for termination scenario
                #[cfg(feature = "tracing")]
                let on_stop_span = tracing::debug_span!("actor_on_stop", killed);
                #[cfg(not(feature = "tracing"))]
                let on_stop_span = tracing::Span::none();

                if let Err(e) = run_with_actor_scope!(
                    actor_id,
                    actor.on_stop(&actor_weak, killed).instrument(on_stop_span)
                ) {
                    error!("Actor {actor_id} on_stop failed during termination: {e}");
                    return ActorResult::Failed {
                        failure: ActorFailure::OnStop { actor, error: e },
                        killed,
                    };
                }
                break; // Exit the loop
            }

            // Process priority messages with higher priority than the regular mailbox.
            // When the priority channel is disabled (`None`), this branch becomes a
            // never-ready future and is effectively skipped on every iteration.
            maybe_priority = async {
                match chans.priority_receiver.as_mut() {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending::<Option<MailboxMessage>>().await,
                }
            } => {
                match maybe_priority {
                    Some(MailboxMessage::Envelope { payload, reply_channel, actor_ref, ask_edge: _ask_edge }) => {
                        process_envelope!(
                            actor_id = actor_id,
                            actor = actor,
                            payload = payload,
                            reply_channel = reply_channel,
                            actor_ref = actor_ref,
                            span_name = "actor_process_priority_message",
                            record = record_priority_message,
                            metrics = metrics,
                        );
                        // `_ask_edge` (deadlock-detection token) drops here, right
                        // after the reply was sent — removing the wait-for edge
                        // before the next message is processed.
                    }
                    Some(MailboxMessage::StopGracefully(_)) => {
                        // Invariant: stop() only writes to the regular mailbox, never the
                        // priority channel. Hitting this arm would mean a future change
                        // started routing StopGracefully through priority too — flag it
                        // loudly in debug builds.
                        debug_assert!(
                            false,
                            "MailboxMessage::StopGracefully observed on the priority channel; \
                             priority channel must only carry Envelope variants"
                        );
                    }
                    None => {
                        // All strong priority senders were dropped. A closed receiver
                        // returns Ready(None) on every poll, which would busy-loop the
                        // priority branch forever. Disable the branch by clearing the
                        // receiver — subsequent iterations hit the `None` arm of the
                        // async block above and resolve to `pending()`. The actor stays
                        // alive on the regular mailbox until normal termination.
                        chans.priority_receiver = None;
                    }
                }
            }

            // Install newly subscribed idle streams as soon as they arrive.
            // Subscriptions are typically pushed from `on_start` (before this
            // loop runs the first time) or from a message handler that just
            // completed. Polling this branch ahead of the regular mailbox
            // ensures freshly-added streams are active before the next message
            // is processed. When the channel closes (all `ActorRef`/`ActorWeak`
            // strong senders dropped) we set the option to None so the branch
            // becomes pending — graceful termination then propagates via the
            // mailbox arm below.
            maybe_subscription = async {
                match chans.idle_subscribe_receiver.as_mut() {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending::<Option<crate::ErasedIdleStream>>().await,
                }
            } => {
                match maybe_subscription {
                    Some(stream) => {
                        idle_streams.push(unerase_idle_stream::<T>(stream));
                    }
                    None => {
                        chans.idle_subscribe_receiver = None;
                    }
                }
            }

            // Process incoming messages from the actor's mailbox
            // Messages can be: regular message envelopes or graceful stop signals
            maybe_message = chans.receiver.recv() => {
                match maybe_message {
                    Some(MailboxMessage::Envelope { payload, reply_channel, actor_ref, ask_edge: _ask_edge }) => {
                        process_envelope!(
                            actor_id = actor_id,
                            actor = actor,
                            payload = payload,
                            reply_channel = reply_channel,
                            actor_ref = actor_ref,
                            span_name = "actor_process_message",
                            record = record_message,
                            metrics = metrics,
                        );
                        // `_ask_edge` (deadlock-detection token) drops here, right
                        // after the reply was sent — removing the wait-for edge
                        // before the next message is processed.
                    }
                    msg @ (Some(MailboxMessage::StopGracefully(_)) | None) => {
                        match &msg {
                            Some(_) => debug!("Actor termination: explicit graceful stop"),
                            None => debug!("Actor termination: all strong refs dropped"),
                        }

                        // No further idle subscriptions will be installed: close
                        // the subscribe channel now so concurrent subscribe_idle
                        // calls fail fast with Error::Send instead of returning
                        // Ok for a stream that would be silently discarded.
                        if let Some(rx) = chans.idle_subscribe_receiver.as_mut() {
                            rx.close();
                        }

                        // Drain any priority messages already enqueued before stopping.
                        // close() refuses *new* priority sends (they get Closed errors
                        // and are recorded as dead letters), but tokio documents that a
                        // sender which already acquired a `Permit` — and `send().await`
                        // is reserve-then-send under the hood — can still deliver after
                        // close(). `recv()` is the only drain that observes those
                        // in-flight permit sends: it returns `None` only once the buffer
                        // is empty *and* every outstanding permit has been consumed. A
                        // `try_recv()` loop here would race with a permit holder and
                        // silently drop its message without a dead letter.
                        if let Some(rx) = chans.priority_receiver.as_mut() {
                            rx.close();
                            loop {
                                // A bare `recv().await` here can park forever: a
                                // sender whose `send().await` is cancelled (its
                                // timeout fires) right around close() briefly
                                // holds — then silently releases — the channel
                                // permit, and tokio does not wake the receiver on
                                // that release. With the caller still holding an
                                // ActorRef (so the channel never fully closes),
                                // the lost wakeup becomes a deadlock. The bounded
                                // wait converts it into drain completion, which
                                // is safe: a full quiet window with no delivery
                                // means no sender is mid-send (a granted permit
                                // is pushed synchronously in the same poll).
                                let msg = match tokio::time::timeout(
                                    PRIORITY_DRAIN_QUIET_PERIOD,
                                    rx.recv(),
                                )
                                .await
                                {
                                    Ok(Some(msg)) => msg,
                                    Ok(None) | Err(_) => break,
                                };
                                match msg {
                                    MailboxMessage::Envelope { payload, reply_channel, actor_ref, ask_edge: _ask_edge } => {
                                        process_envelope!(
                                            actor_id = actor_id,
                                            actor = actor,
                                            payload = payload,
                                            reply_channel = reply_channel,
                                            actor_ref = actor_ref,
                                            span_name = "actor_drain_priority_message",
                                            record = record_priority_message,
                                            metrics = metrics,
                                        );
                                    }
                                    MailboxMessage::StopGracefully(_) => {
                                        // Same invariant as the priority select! branch:
                                        // stop() never writes to the priority channel.
                                        debug_assert!(
                                            false,
                                            "MailboxMessage::StopGracefully observed during \
                                             priority drain; priority channel must only \
                                             carry Envelope variants"
                                        );
                                    }
                                }
                            }
                        }

                        // Call on_stop for graceful stop scenario
                        #[cfg(feature = "tracing")]
                        let on_stop_span = tracing::debug_span!("actor_on_stop", killed = false);
                        #[cfg(not(feature = "tracing"))]
                        let on_stop_span = tracing::Span::none();

                        if let Err(e) = run_with_actor_scope!(
                            actor_id,
                            actor.on_stop(&actor_weak, false).instrument(on_stop_span)
                        ) {
                            error!("Actor {actor_id} on_stop failed during graceful stop: {e}");
                            return ActorResult::Failed {
                                failure: ActorFailure::OnStop { actor, error: e },
                                killed: false,
                            };
                        }

                        break;
                    }
                }
            }

            // Dispatch one event from the merged set of subscribed idle streams
            // to the actor's `on_idle` handler. The `if !idle_streams.is_empty()`
            // guard is an optimization, not a correctness requirement: on an
            // empty set `SelectAll::next()` resolves to `Poll::Ready(None)`
            // immediately, the `Some(event)` pattern fails to match, and
            // `select!` merely disables this branch for the remainder of the
            // current call — costing one wasted poll per loop iteration. The
            // guard skips that poll entirely.
            //
            // Each underlying stream is responsible for its own cancel-safety.
            // Streams that complete (return None) are removed from the set
            // automatically by `SelectAll`.
            Some(event) = idle_streams.next(), if !idle_streams.is_empty() => {
                #[cfg(feature = "tracing")]
                let on_idle_span = tracing::debug_span!("actor_on_idle");
                #[cfg(not(feature = "tracing"))]
                let on_idle_span = tracing::Span::none();

                #[cfg(feature = "metrics")]
                let metrics_start = std::time::Instant::now();

                let result = run_with_actor_scope!(
                    actor_id,
                    actor.on_idle(event, &actor_weak).instrument(on_idle_span)
                );

                // Same recording discipline as process_envelope!: only after a
                // normal Ok return, so failures and cancellations do not
                // inflate the "successfully processed" counters.
                #[cfg(feature = "metrics")]
                if result.is_ok() {
                    metrics.record_idle_event(metrics_start.elapsed());
                }

                if let Err(e) = result {
                    error!("Actor {actor_id} on_idle error: {e}");

                    // No further idle subscriptions will be installed: close the
                    // subscribe channel now so concurrent subscribe_idle calls
                    // fail fast instead of returning Ok for a discarded stream.
                    if let Some(rx) = chans.idle_subscribe_receiver.as_mut() {
                        rx.close();
                    }

                    // Call on_stop for cleanup even after on_idle failure
                    #[cfg(feature = "tracing")]
                    let on_stop_span = tracing::debug_span!("actor_on_stop", killed = false);
                    #[cfg(not(feature = "tracing"))]
                    let on_stop_span = tracing::Span::none();

                    let failure = match run_with_actor_scope!(
                        actor_id,
                        actor.on_stop(&actor_weak, false).instrument(on_stop_span)
                    ) {
                        Err(stop_err) => {
                            error!(
                                "Actor {actor_id} on_stop failed during on_idle error cleanup: {stop_err}"
                            );
                            ActorFailure::OnIdleThenOnStop {
                                actor,
                                error: e,
                                stop_error: stop_err,
                            }
                        }
                        Ok(()) => ActorFailure::OnIdle { actor, error: e },
                    };

                    // `killed` is necessarily false here: the only assignment to
                    // true happens in the terminate arm, which returns or breaks
                    // out of the loop before this arm can run again.
                    return ActorResult::Failed {
                        failure,
                        killed: false,
                    };
                }
            }
        }
    }

    // Cleanup happens in `chans`'s Drop (close the terminate channel to
    // signal shutdown completion, then record dead letters for messages that
    // were accepted but never processed) — shared with every early-return and
    // unwind path above.
    debug!("Actor {actor_id} lifecycle completed - exiting runtime loop.");

    // Return the final actor state - successful completion
    ActorResult::Completed { actor, killed }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Probe;

    impl Actor for Probe {
        type Args = ();
        type Error = std::convert::Infallible;
        type IdleEvent = ();

        async fn on_start(_: (), _: &ActorRef<Self>) -> std::result::Result<Self, Self::Error> {
            Ok(Probe)
        }
    }

    // tokio 1.22 (the declared minimum) panics in `tokio::spawn` while still
    // holding the task future, so a guard built before that call is dropped
    // during the unwind and logs a panic record for a task that never existed.
    // Newer tokio drops the future before panicking, so the record check in
    // tests/panic_diagnostics_tests.rs cannot fail on the lockfile's tokio.
    // This checks the order itself, on any tokio: outside a runtime, `spawn`
    // must panic before any guard is built.
    #[test]
    fn spawn_outside_runtime_panics_before_building_the_guard() {
        let before = GUARDS_BUILT.with(|n| n.get());

        let spawned = std::panic::catch_unwind(|| crate::spawn::<Probe>(()));

        assert!(spawned.is_err(), "spawn outside a Tokio runtime must panic");
        assert_eq!(
            GUARDS_BUILT.with(|n| n.get()),
            before,
            "the drain guard must not exist when spawn panics for a missing runtime"
        );
    }
}
