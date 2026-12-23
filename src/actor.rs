// Copyright 2022 Jeff Kim <hiking90@gmail.com>
// SPDX-License-Identifier: Apache-2.0

use crate::actor_ref::{ActorRef, ActorRefInner};
use crate::mailbox::MailboxReceivers;
use crate::{ActorFailure, ActorResult, ActorWeak, ControlSignal, MailboxMessage};
use futures::stream::{BoxStream, FuturesUnordered, Stream, StreamExt, StreamFuture};
use std::ops::{Deref, DerefMut};
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::pin::Pin;
use std::task::{Context, Poll};
use std::{fmt::Debug, future::Future, sync::Weak};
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
        Err(_) => crate::actor_type_mismatch("an idle-event stream"),
    }
}

/// Holds a value of a user's type that the actor task may drop while a panic is
/// unwinding. A panic in the value's own `Drop` is then caught, because a second
/// panic that escapes a `Drop` during an unwind aborts the process. Without an
/// unwind in progress it propagates like any other panic.
struct AbortGuard<V>(Option<V>);

impl<V> AbortGuard<V> {
    const HELD: &'static str = "only consuming or dropping the guard takes the value out";

    fn new(value: V) -> Self {
        AbortGuard(Some(value))
    }

    fn into_inner(mut self) -> V {
        self.0.take().expect(Self::HELD)
    }
}

impl<V> Deref for AbortGuard<V> {
    type Target = V;

    fn deref(&self) -> &V {
        self.0.as_ref().expect(Self::HELD)
    }
}

impl<V> DerefMut for AbortGuard<V> {
    fn deref_mut(&mut self) -> &mut V {
        self.0.as_mut().expect(Self::HELD)
    }
}

impl<V> Drop for AbortGuard<V> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let _ = catch_unwind(AssertUnwindSafe(|| drop(self.0.take())));
        }
    }
}

impl<S: Stream + Unpin> Stream for AbortGuard<S> {
    type Item = S::Item;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<S::Item>> {
        (**self).poll_next_unpin(cx)
    }
}

/// The idle streams installed in an actor's runtime loop.
///
/// The set drops its streams in a loop that a panic in one stream's `Drop` ends,
/// which leaks the others. This drops every one of them first and then re-raises
/// the first panic. During an unwind there is none to re-raise: each
/// [`AbortGuard`] has caught its own.
///
/// Not a `SelectAll`, which merges streams in the same way: before futures 0.3.15
/// it gives no access to the streams it holds, and before 0.3.33 its `IntoIter`
/// leaks memory for every stream that is pending.
///
/// Generic over the event type, not the actor type: actors with the same event
/// type then share this code. The compiler can also merge the drop code of their
/// task futures, but only if nothing else in it differs.
struct IdleStreams<E>(FuturesUnordered<StreamFuture<AbortGuard<BoxStream<'static, E>>>>);

impl<E> IdleStreams<E> {
    fn push(&mut self, stream: BoxStream<'static, E>) {
        self.0.push(AbortGuard::new(stream).into_future());
    }

    /// Waits for the next event of any stream and removes the streams that end
    /// meanwhile. Returns `None` once no stream is left.
    ///
    /// Cancel-safe: a stream that yielded an event is back in the set before the
    /// event is returned, with no await point in between.
    async fn next(&mut self) -> Option<E> {
        loop {
            if let (Some(event), stream) = self.0.next().await? {
                self.0.push(stream.into_future());
                return Some(event);
            }
        }
    }
}

impl<E> Drop for IdleStreams<E> {
    fn drop(&mut self) {
        let mut result = Ok(());
        for slot in self.0.iter_mut().filter_map(StreamFuture::get_mut) {
            // Still guarded, so that a panic during an unwind is caught.
            let stream = AbortGuard(slot.0.take());
            result = result.and(catch_unwind(AssertUnwindSafe(|| drop(stream))));
        }
        if let Err(panic) = result {
            resume_unwind(panic);
        }
    }
}

/// Upper bound on how long the graceful-stop priority drain waits for one more
/// message before concluding the channel is quiet.
///
/// The drain (see the `StopGracefully` arm in [`run_actor_lifecycle`]) must use
/// `recv()` rather than `try_recv()` to observe sends from permits acquired
/// before `close()`, but a bare `recv().await` can suffer a lost wakeup when a
/// racing send is cancelled around `close()` (before tokio 1.53, its briefly-held
/// permit is released without a receiver wake). Under prompt scheduling, one full quiet
/// window with no delivery means no sender is mid-send: a granted permit is
/// pushed synchronously in the same poll of its sender task, so a window that
/// stays quiet has seen every deliverable message. The exception is a sender
/// that holds a granted permit but is stalled past the window (e.g. its thread
/// is preempted) — its message is not processed but discarded, by the final
/// drain or by the sender itself (see [`crate::mailbox`]). The window is paid at
/// most once per graceful stop, and only if a permit is still outstanding when
/// the channel runs empty.
const PRIORITY_DRAIN_QUIET_PERIOD: std::time::Duration = std::time::Duration::from_millis(10);

/// How many idle events the runtime loop dispatches before it yields to the
/// Tokio scheduler (see the idle arm in [`run_actor_lifecycle`]).
///
/// A yield costs far more than dispatching an event, so the interval spreads
/// that cost over many events. A larger interval makes the other tasks on the
/// same worker thread wait longer.
const IDLE_EVENTS_PER_YIELD: u32 = 256;

/// Owns every inbound channel receiver for the lifetime of the actor task and
/// runs the final-shutdown drain ([`shut_down`](crate::mailbox::shut_down)) when
/// dropped.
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
    receivers: MailboxReceivers,
    terminate_receiver: mpsc::Receiver<ControlSignal>,
    /// Where the drain leaves the receivers for late senders. Weak, so that the
    /// actor's own task does not keep the actor from stopping by ref-drop.
    actor: Weak<ActorRefInner>,
}

impl LifecycleChannels {
    pub(crate) fn new(
        actor_id: crate::Identity,
        receivers: MailboxReceivers,
        terminate_receiver: mpsc::Receiver<ControlSignal>,
        actor: Weak<ActorRefInner>,
    ) -> Self {
        #[cfg(test)]
        GUARDS_BUILT.with(|n| n.set(n.get() + 1));
        LifecycleChannels {
            actor_id,
            receivers,
            terminate_receiver,
            actor,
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
        // Only to release this task's waker (see `recv_now`): a `kill()` found
        // here comes too late to have an effect.
        let _ = crate::mailbox::recv_now(&mut self.terminate_receiver);
        let receivers = std::mem::take(&mut self.receivers);
        let actor = self.actor.upgrade();
        let mailbox = actor.as_ref().map(|actor| &actor.mailbox);
        let drain = std::panic::AssertUnwindSafe(|| {
            crate::mailbox::shut_down(self.actor_id, receivers, mailbox)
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
            // The `async` block puts the evaluation of `$fut` inside the scope.
            // A hook written as a plain `fn` runs user code before it returns
            // its future.
            crate::CURRENT_ACTOR
                .scope($actor_id, async { $fut.await })
                .await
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
        // neither is counted: the counters cover handlers that ran to
        // completion.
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
/// - A second panic in the `Drop` of the actor, an idle stream or a queued
///   message is caught. One in the `Drop` of a value belonging to the panicking
///   call itself, such as its `args`, message, event or reply, aborts the
///   process.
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
    /// When no capacity is passed at the spawn site, `Some(0)` panics at spawn
    /// time, like a zero capacity passed there. So does a value above
    /// [`tokio::sync::Semaphore::MAX_PERMITS`],
    /// the largest capacity a Tokio mpsc channel accepts.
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
    /// The runtime owns every subscribed stream, merges them into one, and polls that as
    /// one branch of its `select!` loop. When any stream yields an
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
    /// With tokio older than 1.44 the order has an exception: each time the actor's task
    /// has used up its cooperative budget, up to 256 idle events can run ahead of a
    /// `kill()` and of waiting messages.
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
    /// default so that actors which never use idle events neither allocate it nor poll it on
    /// every iteration of the runtime's `select!` loop. Without it,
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
    /// [`on_idle`](Actor::on_idle), whose `Err` does stop the actor.
    ///
    /// The result of this method affects the final [`ActorResult`](crate::ActorResult) returned when awaiting the join handle.
    ///
    /// The `killed` parameter indicates how the actor is being stopped:
    /// - `killed = true`: The actor is being forcefully terminated (via `kill()` call)
    /// - `killed = false`: Every other case: a `stop()` call, every strong reference
    ///   dropped, or an [`on_idle`](Actor::on_idle) error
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
    let actor_id = actor_ref.identity();

    // The receivers live inside the drop guard `chans`, so the shutdown
    // drain runs on every exit — normal returns, handler panics, and task
    // cancellation alike.
    //
    // The return paths below still drop `chans`, and before it the idle streams,
    // by hand. Both drops run user code (a queued message's or a stream's `Drop`).
    // If that panicked after the return value was built, the value would leak
    // (rust-lang/rust#47949), and the actor's own `Drop` would never run.
    //
    // The unwind of such a panic, or of one in a hook or a handler, drops the
    // user's values this function still owns: the actor, the errors and the idle
    // streams. Each is kept in an `AbortGuard` from the moment it arrives.

    #[cfg(feature = "tracing")]
    let on_start_span = tracing::debug_span!("actor_on_start");
    #[cfg(not(feature = "tracing"))]
    let on_start_span = tracing::Span::none();

    let mut actor = match run_with_actor_scope!(
        actor_id,
        T::on_start(args, &actor_ref).instrument(on_start_span)
    ) {
        Ok(actor) => {
            let actor = AbortGuard::new(actor);
            debug!("Actor {actor_id} on_start completed successfully.");
            actor
        }
        Err(e) => {
            let e = AbortGuard::new(e);
            error!("Actor {actor_id} on_start failed: {}", *e);
            drop(chans);
            return ActorResult::Failed {
                failure: ActorFailure::OnStart {
                    error: e.into_inner(),
                },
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

    // Set by the arm that breaks out of the loop.
    let killed;

    let MailboxReceivers {
        regular,
        priority,
        idle_subscribe,
    } = &mut chans.receivers;
    let regular = regular
        .as_mut()
        .expect("only the shutdown drain removes the regular queue");

    // Aggregates every stream registered via `ActorRef::subscribe_idle`. New
    // streams arrive on `idle_subscribe`; completed streams are removed by
    // `IdleStreams::next`.
    let mut idle_streams = IdleStreams::<T::IdleEvent>(FuturesUnordered::new());
    let mut idle_events_since_yield = 0;

    // Main actor processing loop. The `tokio::select!` is `biased` with this
    // priority order: termination signals → priority mailbox → new idle
    // subscriptions → regular mailbox → idle events.
    //
    // Streams subscribed during `on_start` are therefore installed before the
    // first regular message and the first idle event. Draining them in a loop
    // of their own up here would postpone `kill()` for as long as other threads
    // keep subscribing, and would not yield to the runtime meanwhile.
    //
    // The priority and idle-subscribe arms receive `None` when the queue was not
    // enabled at spawn, or when the last strong reference is being dropped. The
    // pattern then does not match and `select!` skips the arm for the rest of
    // the call. In the second case the regular queue loses its sender in the same
    // drop, and its arm ends the loop.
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
                // can still slip through; its stream is discarded, see
                // `crate::mailbox`.)
                if let Some(rx) = idle_subscribe.as_mut() {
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
                    let e = AbortGuard::new(e);
                    error!("Actor {actor_id} on_stop failed during termination: {}", *e);
                    drop(idle_streams);
                    drop(chans);
                    return ActorResult::Failed {
                        failure: ActorFailure::OnStop {
                            actor: actor.into_inner(),
                            error: e.into_inner(),
                        },
                        killed,
                    };
                }
                break; // Exit the loop
            }

            // Process priority messages with higher priority than the regular mailbox.
            Some(message) = async { priority.as_mut()?.recv().await } => {
                match message {
                    MailboxMessage::Envelope { payload, reply_channel, actor_ref, ask_edge: _ask_edge } => {
                        process_envelope!(
                            actor_id = actor_id,
                            actor = *actor,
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
                    MailboxMessage::StopGracefully(_) => {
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
                }
            }

            // Install newly subscribed idle streams as soon as they arrive.
            // Subscriptions are typically pushed from `on_start` (before this
            // loop runs the first time) or from a message handler that just
            // completed. Polling this branch ahead of the regular mailbox
            // ensures freshly-added streams are active before the next message
            // is processed.
            Some(stream) = async { idle_subscribe.as_mut()?.recv().await } => {
                idle_streams.push(unerase_idle_stream::<T>(stream));
            }

            // Process incoming messages from the actor's mailbox
            // Messages can be: regular message envelopes or graceful stop signals
            maybe_message = regular.recv() => {
                match maybe_message {
                    Some(MailboxMessage::Envelope { payload, reply_channel, actor_ref, ask_edge: _ask_edge }) => {
                        process_envelope!(
                            actor_id = actor_id,
                            actor = *actor,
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
                        // A `kill()` that came before the stop signal, or before the
                        // drop of the last reference, wins. It is not observed yet if
                        // both happened after this `select!` polled the terminate arm.
                        //
                        // Nor is it in the queue yet if it left the signal to a
                        // `kill()` on another thread. That one borrows a reference
                        // until its signal is queued, so `None` needs no such check.
                        killed = matches!(
                            crate::mailbox::recv_now(&mut chans.terminate_receiver),
                            Some(Some(_))
                        ) || matches!(
                            &msg,
                            Some(MailboxMessage::StopGracefully(actor)) if actor.kill_in_progress()
                        );
                        match &msg {
                            _ if killed => debug!("Actor termination via kill() method"),
                            Some(_) => debug!("Actor termination: explicit graceful stop"),
                            None => debug!("Actor termination: all strong refs dropped"),
                        }

                        // No further idle subscriptions will be installed: close
                        // the subscribe channel now so concurrent subscribe_idle
                        // calls fail fast with Error::Send instead of returning
                        // Ok for a stream that would be silently discarded.
                        if let Some(rx) = idle_subscribe.as_mut() {
                            rx.close();
                        }

                        // Unless killed, drain any priority messages already enqueued
                        // before stopping.
                        // close() refuses *new* priority sends (they get Closed errors
                        // and are recorded as dead letters), but tokio documents that a
                        // sender which already acquired a `Permit` — and `send().await`
                        // is reserve-then-send under the hood — can still deliver after
                        // close(). `recv()` is the only drain that observes those
                        // in-flight permit sends: it returns `None` only once the buffer
                        // is empty *and* every outstanding permit has been consumed. A
                        // `try_recv()` loop here would race with a permit holder, whose
                        // message would then be discarded instead of processed.
                        if let Some(rx) = priority.as_mut().filter(|_| !killed) {
                            rx.close();
                            loop {
                                // A bare `recv().await` here can park forever: a
                                // sender whose `send().await` is cancelled (its
                                // timeout fires) right around close() briefly
                                // holds — then silently releases — the channel
                                // permit, and tokio before 1.53 does not wake the
                                // receiver on that release. With the caller still holding an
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
                                            actor = *actor,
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

                        // Call on_stop for graceful stop scenario, or for the kill found above
                        #[cfg(feature = "tracing")]
                        let on_stop_span = tracing::debug_span!("actor_on_stop", killed);
                        #[cfg(not(feature = "tracing"))]
                        let on_stop_span = tracing::Span::none();

                        if let Err(e) = run_with_actor_scope!(
                            actor_id,
                            actor.on_stop(&actor_weak, killed).instrument(on_stop_span)
                        ) {
                            let e = AbortGuard::new(e);
                            let how = if killed { "termination" } else { "graceful stop" };
                            error!("Actor {actor_id} on_stop failed during {how}: {}", *e);
                            drop(idle_streams);
                            drop(chans);
                            return ActorResult::Failed {
                                failure: ActorFailure::OnStop {
                                    actor: actor.into_inner(),
                                    error: e.into_inner(),
                                },
                                killed,
                            };
                        }

                        break;
                    }
                }
            }

            // Dispatch one event from the merged set of subscribed idle streams
            // to the actor's `on_idle` handler. The `if !idle_streams.0.is_empty()`
            // guard is an optimization, not a correctness requirement: on an
            // empty set `IdleStreams::next()` resolves to `Poll::Ready(None)`
            // immediately, the `Some(event)` pattern fails to match, and
            // `select!` merely disables this branch for the remainder of the
            // current call — costing one wasted poll per loop iteration. The
            // guard skips that poll entirely.
            //
            // Each underlying stream is responsible for its own cancel-safety.
            // Streams that complete (return None) are removed from the set
            // by `IdleStreams::next`.
            Some(event) = idle_streams.next(), if !idle_streams.0.is_empty() => {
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
                // inflate the idle counters, which cover successful returns only.
                #[cfg(feature = "metrics")]
                if result.is_ok() {
                    metrics.record_idle_event(metrics_start.elapsed());
                }

                if let Err(e) = result {
                    let e = AbortGuard::new(e);
                    error!("Actor {actor_id} on_idle error: {}", *e);

                    // No further idle subscriptions will be installed: close the
                    // subscribe channel now so concurrent subscribe_idle calls
                    // fail fast instead of returning Ok for a discarded stream.
                    if let Some(rx) = idle_subscribe.as_mut() {
                        rx.close();
                    }

                    // Call on_stop for cleanup even after on_idle failure
                    #[cfg(feature = "tracing")]
                    let on_stop_span = tracing::debug_span!("actor_on_stop", killed = false);
                    #[cfg(not(feature = "tracing"))]
                    let on_stop_span = tracing::Span::none();

                    let stop_error = match run_with_actor_scope!(
                        actor_id,
                        actor.on_stop(&actor_weak, false).instrument(on_stop_span)
                    ) {
                        Err(stop_err) => {
                            let stop_err = AbortGuard::new(stop_err);
                            error!(
                                "Actor {actor_id} on_stop failed during on_idle error cleanup: {}",
                                *stop_err
                            );
                            Some(stop_err)
                        }
                        Ok(()) => None,
                    };

                    // Reported as `killed: false` even if a `kill()` is waiting by
                    // now: the error ended the actor (see `ActorResult::Failed`).
                    drop(idle_streams);
                    drop(chans);
                    let (actor, error) = (actor.into_inner(), e.into_inner());
                    return ActorResult::Failed {
                        failure: match stop_error {
                            Some(stop_error) => ActorFailure::OnIdleThenOnStop {
                                actor,
                                error,
                                stop_error: stop_error.into_inner(),
                            },
                            None => ActorFailure::OnIdle { actor, error },
                        },
                        killed: false,
                    };
                }

                // The yield is for the other tasks on this worker thread: streams
                // that are always ready would otherwise keep this task from ever
                // yielding, and none of them would run. This actor's own `kill()`
                // and messages do not need it, because the arms above are checked
                // before every idle event. The exception is tokio before 1.44:
                // once the task's coop budget is used up, every `recv()` above
                // stays pending until the task yields, and `select!` did not
                // check the budget.
                idle_events_since_yield += 1;
                if idle_events_since_yield == IDLE_EVENTS_PER_YIELD {
                    idle_events_since_yield = 0;
                    tokio::task::yield_now().await;
                }
            }
        }
    }

    // Cleanup happens in `chans`'s Drop (close the terminate channel to
    // signal shutdown completion, then record dead letters for messages that
    // were accepted but never processed) — shared with every early-return and
    // unwind path above.
    debug!("Actor {actor_id} lifecycle completed - exiting runtime loop.");
    drop(idle_streams);
    drop(chans);

    // Return the final actor state - successful completion
    ActorResult::Completed {
        actor: actor.into_inner(),
        killed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::FutureExt;
    use std::sync::Arc;
    use std::task::{Wake, Waker};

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

    /// Remembers the `killed` flag its `on_stop` got, and fails there if told to.
    struct Stopping {
        fail: bool,
        messages: u32,
        killed: Option<bool>,
    }

    impl Actor for Stopping {
        type Args = bool;
        type Error = &'static str;
        type IdleEvent = ();

        async fn on_start(
            fail: bool,
            _: &ActorRef<Self>,
        ) -> std::result::Result<Self, &'static str> {
            Ok(Stopping {
                fail,
                messages: 0,
                killed: None,
            })
        }

        async fn on_stop(
            &mut self,
            _: &ActorWeak<Self>,
            killed: bool,
        ) -> std::result::Result<(), &'static str> {
            self.killed = Some(killed);
            if self.fail {
                Err("configured failure")
            } else {
                Ok(())
            }
        }
    }

    impl Message<()> for Stopping {
        type Reply = ();

        async fn handle(&mut self, _: (), _: &ActorRef<Self>) {
            self.messages += 1;
        }
    }

    /// Runs the closure when the last clone of the waker made from it is dropped.
    struct DropHook(Option<Box<dyn FnOnce() + Send + Sync>>);

    impl Wake for DropHook {
        fn wake(self: Arc<Self>) {
            drop(self);
        }
    }

    impl Drop for DropHook {
        fn drop(&mut self) {
            if let Some(hook) = self.0.take() {
                hook();
            }
        }
    }

    // The hook stands for another thread that calls `kill()` and then ends the
    // actor in a different way, after the terminate arm was polled and before the
    // regular arm finds something.
    //
    // `recv` on an empty queue replaces the waker left by the previous poll, and
    // then looks at the queue once more. The regular queue is the last one polled,
    // so the last clone of that waker is dropped there, between the two.
    //
    // In the `other_kill` case yet another thread is inside `kill()`: it has taken
    // the slot of the terminate channel, but its signal is not in the queue.
    #[test]
    fn kill_wins_over_a_stop_or_ref_drop_that_follows_it() {
        // Discarding the priority message records a dead letter.
        let _counter = crate::dead_letter::lock_counter_for_test();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();

        // Tokio gives a task a budget of 128 operations per poll. The second look
        // at the terminate queue has to work without any left.
        for spent in 0..=128 {
            for (stop, fail, other_kill) in [
                (true, false, false),
                (true, true, false),
                (false, false, false),
                (true, false, true),
            ] {
                let (mailbox, receivers) = crate::mailbox::channels(1, Some(1), None);
                let (terminate_tx, terminate_rx) = mpsc::channel(1);
                let _permit = other_kill.then(|| terminate_tx.clone().try_reserve_owned().unwrap());
                let actor_ref = ActorRef::<Stopping>::new(
                    crate::Identity::new(1, "Stopping"),
                    mailbox,
                    terminate_tx,
                    #[cfg(feature = "metrics")]
                    Arc::new(crate::metrics::MetricsCollector::new()),
                );
                let chans = LifecycleChannels::new(
                    actor_ref.identity(),
                    receivers,
                    terminate_rx,
                    Arc::downgrade(&actor_ref.inner),
                );
                let mut lifecycle = Box::pin(run_actor_lifecycle(fail, actor_ref.clone(), chans));

                let hook = DropHook(Some(Box::new(move || {
                    actor_ref.kill();
                    if stop {
                        let sent = tokio::task::unconstrained(async {
                            let timeout = std::time::Duration::from_secs(1);
                            actor_ref.tell_priority((), timeout).await.unwrap();
                            actor_ref.stop().await;
                        });
                        sent.now_or_never().expect("both queues have room");
                    }
                    drop(actor_ref);
                })));
                let waker = Waker::from(Arc::new(hook));
                let first_poll = lifecycle.as_mut().poll(&mut Context::from_waker(&waker));
                assert!(first_poll.is_pending());
                drop(waker);

                let result = runtime.block_on(async {
                    let (tx, mut rx) = mpsc::unbounded_channel();
                    for _ in 0..spent {
                        tx.send(()).unwrap();
                        rx.recv().await.unwrap();
                    }
                    tokio::time::timeout(std::time::Duration::from_secs(10), lifecycle)
                        .await
                        .expect("the hook ends the actor")
                });
                let case =
                    format!("spent {spent}, stop {stop}, fail {fail}, other kill {other_kill}");
                assert!(result.was_killed(), "{case}");
                assert_eq!(result.is_failed(), fail, "{case}");
                let actor = result.into_actor().unwrap();
                assert_eq!(actor.killed, Some(true), "{case}");
                assert_eq!(actor.messages, 0, "{case}");
            }
        }
    }
}
