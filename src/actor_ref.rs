// Copyright 2022 Jeff Kim <hiking90@gmail.com>
// SPDX-License-Identifier: Apache-2.0

use crate::actor::IdleEventStream;
use crate::error::{Channel, Error, Operation, Result};
use crate::mailbox::Mailbox;
use crate::Identity;
use crate::{Actor, ControlSignal, MailboxMessage, Message};
use futures::stream::{BoxStream, Stream, StreamExt};
use std::fmt;
use std::future::Future;
use std::marker::PhantomData;
use std::sync::{Arc, Weak};
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};
use tokio::runtime::{Handle, RuntimeFlavor};
use tokio::sync::{mpsc, oneshot};
use tracing::{debug, info, warn};

/// If the calling thread is currently inside a multi-thread Tokio runtime,
/// returns a `Handle` to it. Otherwise (no runtime, or current_thread runtime)
/// returns `None`.
///
/// The blocking_* APIs use this to take a fast path: instead of
/// spawning a new OS thread, they wait on the calling thread inside
/// `block_in_place` (see [`block_on_current_runtime`] and
/// [`block_on_with_deadline`]).
/// `block_in_place` requires a multi-thread runtime, so current_thread is
/// excluded here and falls back to the original "new thread + new runtime"
/// path. The comparison deliberately allows *only* `MultiThread`: should tokio
/// ever add another flavor to the `#[non_exhaustive]` enum, the safe failure
/// mode is the slow path, not a `block_in_place` panic.
#[inline]
fn current_multi_thread_handle() -> Option<Handle> {
    let handle = Handle::try_current().ok()?;
    (handle.runtime_flavor() == RuntimeFlavor::MultiThread).then_some(handle)
}

/// Fast-path helper for a `blocking_*` call without a deadline: runs `fut` to
/// completion on the caller's own multi-thread runtime via `block_in_place` +
/// `block_on`.
#[inline]
fn block_on_current_runtime<R>(handle: Handle, fut: impl std::future::Future<Output = R>) -> R {
    tokio::task::block_in_place(|| handle.block_on(fut))
}

/// What ends the wait of a send that has a timeout.
#[derive(Clone, Copy)]
enum Timer {
    /// The time driver of the runtime that polls the send.
    Runtime,
    /// The thread that polls the send, in [`block_on_with_deadline`]. It polls
    /// again at this instant; `None` is a deadline too far away for `Instant`.
    CallingThread(Option<Instant>),
}

impl Timer {
    /// [`tokio::time::timeout`]. A `fut` passed by value has been dropped when this
    /// returns; the future of this call stores it twice.
    async fn timeout<F: Future>(
        self,
        timeout: Duration,
        fut: F,
    ) -> std::result::Result<F::Output, ()> {
        let mut fut = std::pin::pin!(fut);
        match self {
            Timer::Runtime => tokio::time::timeout(timeout, fut).await.map_err(drop),
            Timer::CallingThread(deadline) => {
                std::future::poll_fn(|cx| match fut.as_mut().poll(cx) {
                    Poll::Ready(output) => Poll::Ready(Ok(output)),
                    Poll::Pending if deadline.is_some_and(|at| Instant::now() >= at) => {
                        Poll::Ready(Err(()))
                    }
                    Poll::Pending => Poll::Pending,
                })
                .await
            }
        }
    }
}

/// Fast-path helper for a `blocking_*` call with a deadline: runs the send to
/// completion on the calling thread, inside `block_in_place`. `send` has to bound
/// every wait in it with the [`Timer`] it is given.
///
/// The deadline cannot be left to the caller's runtime. `block_in_place` passes
/// the worker's other tasks on to a thread of the blocking pool, and with
/// `max_blocking_threads` threads already blocked there is none to take them.
/// Once that has happened to every worker, the runtime stands still together with
/// its time driver, and no deadline kept there passes.
///
/// Nor is the send polled in a runtime made for the call: a message that is not
/// delivered is dropped here, and a task its `Drop` spawns has to reach the
/// caller's runtime.
fn block_on_with_deadline<F: Future>(
    timeout: Duration,
    send: impl FnOnce(Timer) -> F,
) -> F::Output {
    /// The channel holds one wake-up, so one that comes during a poll is not lost.
    struct WakeUp(std::sync::mpsc::SyncSender<()>);

    impl Wake for WakeUp {
        fn wake(self: Arc<Self>) {
            let _ = self.0.try_send(());
        }
    }

    tokio::task::block_in_place(|| {
        let (wake_up, woken) = std::sync::mpsc::sync_channel(1);
        let waker = Waker::from(Arc::new(WakeUp(wake_up)));
        let mut cx = Context::from_waker(&waker);
        let deadline = Instant::now().checked_add(timeout);
        // Unconstrained, because this loop never returns to the scheduler: a coop
        // budget taken over from the calling task would not be refilled.
        let send = tokio::task::unconstrained(send(Timer::CallingThread(deadline)));
        let mut fut = std::pin::pin!(send);
        loop {
            if let Poll::Ready(output) = fut.as_mut().poll(&mut cx) {
                return output;
            }
            // Poll again after a wake-up and at the deadline alike.
            let _ = match deadline {
                Some(at) => woken
                    .recv_timeout(at.saturating_duration_since(Instant::now()))
                    .ok(),
                None => woken.recv().ok(),
            };
        }
    })
}

/// Builds the runtime on which a single `blocking_*` call waits.
fn build_temporary_runtime() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
}

/// Records the message of a `blocking_*` call that had no thread or no runtime to
/// wait on as a
/// [`RuntimeUnavailable`](crate::dead_letter::DeadLetterReason::RuntimeUnavailable)
/// dead letter, and returns the error for the caller.
fn blocking_call_not_started(
    identity: Identity,
    operation: Operation,
    message_type: &'static str,
    details: &str,
    source: std::io::Error,
) -> Error {
    crate::dead_letter::record_erased(
        identity,
        crate::dead_letter::DeadLetterReason::RuntimeUnavailable,
        operation,
        message_type,
    );
    Error::Runtime {
        identity,
        details: details.to_string(),
        source: Some(Arc::new(source)),
    }
}

/// Guard for every `blocking_*` slow path: panics — via Tokio's own internal
/// "can this thread block?" assertion — when the calling thread is currently
/// driving async tasks (a `current_thread` runtime worker, or any thread
/// inside `Handle::block_on`/`Runtime::block_on`).
///
/// Parking such a thread (e.g. in `join()` on a dedicated blocking thread)
/// freezes its runtime: every task on it — including the target actor's
/// message loop — stops being polled, so the wait can never be satisfied and
/// even `kill()` cannot intervene. Tokio's loud panic
/// ("Cannot block the current thread from within a runtime") is strictly
/// better than that silent, unrecoverable hang.
///
/// Threads that are allowed to block — no runtime at all, or a
/// `spawn_blocking` pool thread of any runtime — pass through untouched.
/// Tokio does not expose this assertion as a queryable API, so a `blocking_send`
/// on a fresh non-full channel is used purely for its context check: it never
/// actually blocks and its only effect is the panic in async contexts.
fn assert_current_thread_can_block() {
    if Handle::try_current().is_ok() {
        let (tx, _rx) = mpsc::channel::<()>(1);
        let _ = tx.blocking_send(());
    }
}

/// Slow-path helper shared by `blocking_*` APIs: spawns a dedicated thread,
/// builds a single-thread Tokio runtime on it, and runs `fut` to completion.
///
/// Used only when the caller is *not* inside a multi-thread runtime (i.e. when
/// the fast `block_in_place` path is unavailable). Centralizes the
/// thread/runtime/join boilerplate so all slow paths report errors identically:
/// a failure to spawn the thread or to build the temporary runtime becomes
/// `Error::Runtime` carrying the underlying [`std::io::Error`] as its
/// [`source`](std::error::Error::source). In both cases `fut` is dropped
/// unpolled, so the message never reached the mailbox; that loss is recorded
/// as a [`RuntimeUnavailable`](crate::dead_letter::DeadLetterReason::RuntimeUnavailable)
/// dead letter under `operation` and `message_type`. A worker-thread panic is
/// not recorded: `fut` has been polled by then, so the message may already
/// have been admitted.
///
/// With `deadlock-detection` enabled, the calling actor's task-local identity
/// is captured here and re-established inside the new runtime. Most calls made
/// by a handler or lifecycle hook panic in the blockability guard below, but not
/// one made in `block_in_place` with a `current_thread` runtime entered
/// (`Runtime::enter`). A deadlock panic raised on the dedicated thread is
/// resumed on the caller's thread (preserving the documented panic-on-detection
/// contract); any other worker-thread panic is reported as `Error::Runtime` with
/// `panic_msg` and the panic payload in its details.
fn run_blocking_with_runtime<F, R>(
    identity: Identity,
    operation: Operation,
    message_type: &'static str,
    panic_msg: &'static str,
    fut: F,
) -> Result<R>
where
    F: std::future::Future<Output = Result<R>> + Send + 'static,
    R: Send + 'static,
{
    run_blocking_on(
        identity,
        operation,
        message_type,
        panic_msg,
        fut,
        |body| {
            std::thread::Builder::new()
                .name("rsactor-blocking".to_string())
                .spawn(body)
        },
        build_temporary_runtime,
    )
}

/// The body of [`run_blocking_with_runtime`] with thread spawning and runtime
/// building passed in, so tests can make either step fail.
fn run_blocking_on<F, R, S, B>(
    identity: Identity,
    operation: Operation,
    message_type: &'static str,
    panic_msg: &'static str,
    fut: F,
    spawn: S,
    build: B,
) -> Result<R>
where
    F: std::future::Future<Output = Result<R>> + Send + 'static,
    R: Send + 'static,
    S: FnOnce(
        Box<dyn FnOnce() -> Result<R> + Send + 'static>,
    ) -> std::io::Result<std::thread::JoinHandle<Result<R>>>,
    B: FnOnce() -> std::io::Result<tokio::runtime::Runtime> + Send + 'static,
{
    // `join.join()` below parks the calling thread; refuse loudly if that
    // thread is currently driving a runtime (see the guard's docs).
    assert_current_thread_can_block();

    // Capture the current actor (if any) *before* hopping threads — tokio
    // task-locals do not propagate to new threads or runtimes.
    #[cfg(feature = "deadlock-detection")]
    let caller = crate::CURRENT_ACTOR.try_with(|id| *id).ok();
    // Nor does the current span. The thread enters it before it builds the
    // runtime, so that a failure to do so is recorded in it as well.
    let span = tracing::Span::current();

    let join = spawn(Box::new(move || -> Result<R> {
        let _entered = span.enter();
        let runtime = build().map_err(|e| {
            let details = "Failed to build blocking runtime";
            blocking_call_not_started(identity, operation, message_type, details, e)
        })?;
        #[cfg(feature = "deadlock-detection")]
        {
            match caller {
                Some(id) => runtime.block_on(crate::CURRENT_ACTOR.scope(id, fut)),
                None => runtime.block_on(fut),
            }
        }
        #[cfg(not(feature = "deadlock-detection"))]
        {
            runtime.block_on(fut)
        }
    }))
    .map_err(|e| {
        let details = "Failed to spawn blocking thread";
        blocking_call_not_started(identity, operation, message_type, details, e)
    })?;

    join.join().unwrap_or_else(|payload| {
        // Borrowed from `payload`: the only move of `payload` below is the
        // diverging `resume_unwind`, so no copy of the text is needed.
        let panic_text: Option<&str> = payload
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| payload.downcast_ref::<String>().map(String::as_str));
        // Deadlock detection promises an *immediate panic* on an ask cycle;
        // swallowing it into Error::Runtime would silently downgrade that
        // contract on the slow path.
        #[cfg(feature = "deadlock-detection")]
        if panic_text.is_some_and(|m| m.starts_with(crate::DEADLOCK_PANIC_PREFIX)) {
            std::panic::resume_unwind(payload);
        }
        Err(Error::Runtime {
            identity,
            details: match panic_text {
                Some(text) => format!("{panic_msg}: {text}"),
                None => panic_msg.to_string(),
            },
            source: None,
        })
    })
}

#[cfg(feature = "metrics")]
use crate::metrics::MetricsCollector;

/// A type-safe reference to an actor of type `T`.
///
/// `ActorRef<T>` provides type-safe message passing to actors, ensuring that only
/// messages that the actor can handle are sent, and that reply types are correctly typed.
/// It provides compile-time type safety through Rust's type system and trait bounds.
///
/// ## Type Safety Benefits
///
/// - **Compile-Time Message Validation**: Only messages implementing [`Message<M>`] for actor `T` are accepted
/// - **Automatic Reply Type Inference**: Return types are inferred from trait implementations
/// - **Runtime Work**: Each message, its handler's future and an `ask` reply are boxed; the handler is
///   called through dynamic dispatch, and a `TypeId` comparison recovers the actor type and the reply type
/// - **IDE Support**: Full autocomplete and type checking support
/// - **Prevention of Runtime Type Errors**: Eliminates downcasting failures and type mismatches
///
/// ## Message Passing Methods
///
/// - **Asynchronous Methods**:
///   - [`ask`](ActorRef::ask): Send a message and await a typed reply.
///   - [`ask_with_timeout`](ActorRef::ask_with_timeout): Send a message and await a typed reply with a timeout.
///   - [`tell`](ActorRef::tell): Send a message without waiting for a reply.
///   - [`tell_with_timeout`](ActorRef::tell_with_timeout): Send a message without waiting for a reply with a timeout.
///
/// - **Blocking Methods**:
///   - [`blocking_ask`](ActorRef::blocking_ask): Send a message and block until a typed reply is received (no runtime context required).
///   - [`blocking_tell`](ActorRef::blocking_tell): Send a message and block until it is sent (no runtime context required).
///
///   The `blocking_*` methods can be called from any thread that is allowed
///   to block (no runtime, a `spawn_blocking` thread) and from within a
///   multi-thread Tokio runtime. A thread driving a `current_thread` runtime
///   may not block, so calls there panic (except `blocking_tell` /
///   `blocking_tell_priority` while the mailbox / priority slot has room) —
///   see each method's `# Panics` section.
///
/// - **Control Methods**:
///   - [`stop`](ActorRef::stop): Gracefully stop the actor.
///   - [`kill`](ActorRef::kill): Immediately terminate the actor.
///
/// - **Utility Methods**:
///   - [`identity`](ActorRef::identity): Get the unique ID of the actor.
///   - [`is_alive`](ActorRef::is_alive): Check if the actor is still running.
///   - [`ask_join`](ActorRef::ask_join): Send a message expecting a JoinHandle and await its completion.
///
/// ## Recommended Usage
///
/// Use [`ActorRef<T>`] by default for all actor communication. It provides compile-time
/// guarantees that prevent type-related runtime errors.
///
/// **When to use `ActorRef<T>`**:
/// - Default choice for actor communication
/// - When you know the actor type at compile time
/// - When you want compile-time message validation
/// - When working with strongly-typed actor systems
pub struct ActorRef<T: Actor> {
    /// The channel senders, shared by every clone of this reference.
    pub(crate) inner: Arc<ActorRefInner>,
    /// Ties the reference to its actor type for compile-time message checks.
    /// A `fn` pointer keeps `ActorRef<T>` `Send + Sync` whatever `T` is, as it
    /// was when the senders were fields of this struct. `T` in both argument
    /// and return position makes the reference invariant in `T`: a subtype
    /// coercion would change the `TypeId` that `PayloadHandler::handle_message`
    /// and `unerase_idle_stream` downcast to, and make them panic.
    _actor: PhantomData<fn(T) -> T>,
}

/// The state behind an [`ActorRef`]: the actor's identity and the sender half
/// of each of its channels.
///
/// It has no type parameter for the actor. `ActorRef<T>` is one `Arc` of this
/// struct plus a `PhantomData` marker, so the channel code, the drop code and
/// the shared body of `tell` and `ask` are the same for all actor types.
/// Mailbox envelopes hold the same `Arc` (see [`MailboxMessage`]).
///
/// All strong references to one actor share one `ActorRefInner`, so its
/// senders are created together and dropped together: the actor's channels
/// lose their last strong sender when the last `Arc` is dropped.
pub(crate) struct ActorRefInner {
    /// The unique identifier for this actor instance
    pub(crate) id: Identity,
    /// The regular, priority and idle-subscribe queues into the actor
    pub(crate) mailbox: Mailbox,
    /// Channel for sending control signals (e.g., terminate) to the actor
    terminate_sender: mpsc::Sender<ControlSignal>,
    /// Per-actor metrics collector (when metrics feature is enabled)
    #[cfg(feature = "metrics")]
    pub(crate) metrics: Arc<MetricsCollector>,
}

impl ActorRefInner {
    /// The check behind [`ActorRef::is_alive`], [`ActorWeak::upgrade`] and
    /// [`ActorWeak::is_alive`]: both the regular mailbox and the terminate
    /// channel are open. The priority and idle-subscribe channels are not
    /// consulted.
    #[inline]
    fn is_alive(&self) -> bool {
        !self.mailbox.regular().is_closed() && !self.terminate_sender.is_closed()
    }

    /// Whether a `kill()` holds the only slot of the terminate channel. The slot
    /// is taken before the signal is queued, so the queue can still be empty.
    /// Another `kill()` that finds the slot taken returns in the meantime.
    pub(crate) fn kill_in_progress(&self) -> bool {
        self.terminate_sender.capacity() == 0
    }
}

// Manual `Debug` rather than `#[derive(Debug)]`: no field holds a `T` (the
// actor type appears only in a `PhantomData`), so the derive's implicit
// `T: Debug` bound would needlessly deny `Debug` to `ActorRef<T>` for actor
// types that are not themselves `Debug`.
impl<T: Actor> fmt::Debug for ActorRef<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let inner = &*self.inner;
        let mut s = f.debug_struct("ActorRef");
        s.field("id", &inner.id)
            .field("sender", &inner.mailbox.regular())
            .field("priority_sender", &inner.mailbox.priority())
            .field("terminate_sender", &inner.terminate_sender)
            .field("idle_subscribe_sender", &inner.mailbox.idle_subscribe());
        #[cfg(feature = "metrics")]
        s.field("metrics", &inner.metrics);
        s.finish()
    }
}

impl<T: Actor> ActorRef<T> {
    /// Creates a new type-safe ActorRef.
    pub(crate) fn new(
        id: Identity,
        mailbox: Mailbox,
        terminate_sender: mpsc::Sender<ControlSignal>,
        #[cfg(feature = "metrics")] metrics: Arc<MetricsCollector>,
    ) -> Self {
        Self::from_inner(Arc::new(ActorRefInner {
            id,
            mailbox,
            terminate_sender,
            #[cfg(feature = "metrics")]
            metrics,
        }))
    }

    /// Wraps the shared sender set in a reference typed for actor `T`.
    ///
    /// The caller must pass the `ActorRefInner` of an actor whose type is
    /// `T`. Nothing checks this here; a mismatch surfaces as a panic when a
    /// message sent through the returned reference reaches the actor (see
    /// `PayloadHandler::handle_message`). [`ActorRef::new`] passes the sender
    /// set just created for an actor of type `T`; every other call site
    /// obtains `inner` from an `ActorRef<T>` or `ActorWeak<T>` of the same
    /// `T`, or from an envelope delivered to an actor of type `T`.
    #[inline]
    pub(crate) fn from_inner(inner: Arc<ActorRefInner>) -> Self {
        ActorRef {
            inner,
            _actor: PhantomData,
        }
    }

    /// Returns the unique ID of the actor.
    pub fn identity(&self) -> Identity {
        self.inner.id
    }

    /// Returns `true` if this actor was spawned with the priority channel enabled
    /// via [`SpawnOptions::with_priority`](crate::SpawnOptions::with_priority).
    ///
    /// When this returns `false`, calls to [`tell_priority`](Self::tell_priority),
    /// [`ask_priority`](Self::ask_priority) and their blocking counterparts return
    /// [`Error::PriorityChannelNotEnabled`](crate::Error::PriorityChannelNotEnabled).
    #[inline]
    pub fn has_priority_channel(&self) -> bool {
        self.inner.mailbox.priority().is_some()
    }

    /// Returns `true` if this actor was spawned with the idle-event channel enabled
    /// via [`SpawnOptions::with_idle`](crate::SpawnOptions::with_idle).
    ///
    /// When this returns `false`, [`Actor::on_idle`](crate::Actor::on_idle) is never
    /// driven and [`subscribe_idle`](Self::subscribe_idle) fails with an
    /// [`IdleSubscribeError`] carrying
    /// [`Error::IdleChannelNotEnabled`](crate::Error::IdleChannelNotEnabled).
    #[inline]
    pub fn has_idle_channel(&self) -> bool {
        self.inner.mailbox.idle_subscribe().is_some()
    }

    /// Checks if the actor is still alive by verifying if its channels are open.
    ///
    /// The optional priority channel is intentionally **not** consulted: it is a
    /// secondary channel, and the actor is considered alive as long as the regular
    /// mailbox and the terminate channel remain open.
    ///
    /// **Note**: This is a heuristic, point-in-time check. The channels are
    /// closed only after the actor's loop exits, so this can briefly report
    /// `true` after `on_stop` has already run, and a `true` result does not
    /// guarantee that a subsequent send will succeed. A successful `tell` does
    /// not prove the message is handled either: after `stop()`/`kill()` is
    /// observed, it can still return `Ok` and the message be discarded at
    /// shutdown. To confirm processing, use `ask` and check the reply.
    #[inline]
    pub fn is_alive(&self) -> bool {
        self.inner.is_alive()
    }

    /// Creates a weak, type-safe reference to this actor.
    ///
    /// The returned [`ActorWeak<T>`] can be used to check if the actor is still alive
    /// and optionally upgrade back to a strong [`ActorRef<T>`] without keeping the actor alive.
    /// When the `metrics` feature is enabled, metrics are preserved via strong reference
    /// for post-mortem analysis.
    ///
    /// This is an inherent `&self` method (callable as `actor_ref.downgrade()`
    /// or `ActorRef::downgrade(&actor_ref)`). Inherent methods win method
    /// resolution, so the call stays unambiguous even with the
    /// [`TellHandler`](crate::TellHandler) / [`AskHandler`](crate::AskHandler) /
    /// [`ActorControl`](crate::ActorControl) traits in scope, all of which also
    /// declare a `downgrade`; reach those via trait objects or fully-qualified
    /// syntax.
    pub fn downgrade(&self) -> ActorWeak<T> {
        ActorWeak {
            id: self.inner.id,
            inner: Arc::downgrade(&self.inner),
            #[cfg(feature = "metrics")]
            metrics: self.inner.metrics.clone(),
            _actor: PhantomData,
        }
    }

    /// Resolves once the actor has fully stopped — its runtime loop has exited
    /// (after `on_stop` ran, if it was reached — not on `on_start` failure or a
    /// panic unwind) and the mailbox channel has closed.
    ///
    /// Unlike awaiting the `JoinHandle` returned by [`spawn`](crate::spawn),
    /// this works from any clone of the `ActorRef` and is type-erasable (see
    /// [`ActorControl::wait_stopped`](crate::ActorControl::wait_stopped)), but
    /// it only signals completion — it cannot return the
    /// [`ActorResult`](crate::ActorResult).
    ///
    /// It resolves when the mailbox receiver is closed, which is the first
    /// step of the shutdown drain. Recording
    /// [`DiscardedAtShutdown`](crate::DeadLetterReason::DiscardedAtShutdown)
    /// dead letters for the remaining mailbox messages, and draining the
    /// priority channel, can still be in progress on another worker thread
    /// when this returns. To observe that the drain has finished (e.g. before
    /// reading a dead-letter count), await the `JoinHandle` instead. A send
    /// that is still in progress then can add one more record; the count is
    /// final once those calls have returned as well.
    ///
    /// Returns immediately if the actor has already stopped. Holding this
    /// `ActorRef` (including the `&self` borrowed by this call) keeps the actor
    /// alive against ref-drop termination, so pair this with
    /// [`stop`](Self::stop) / [`kill`](Self::kill) rather than waiting for
    /// ref-drop termination from a live ref.
    ///
    /// # Deadlock warning (self-wait)
    ///
    /// Awaiting this on the actor's **own** `ActorRef` from inside one of its
    /// handlers or lifecycle hooks never completes, whatever the state of the
    /// mailbox: the loop that closes the mailbox is waiting for that handler.
    /// [`kill`](Self::kill) cannot interrupt it, and the `deadlock-detection`
    /// feature does not detect it.
    pub async fn wait_stopped(&self) {
        self.inner.mailbox.regular().closed().await
    }

    /// Registers a [`Stream`] of idle events to be merged into the actor's
    /// runtime. Each event yielded by the stream is dispatched to
    /// [`Actor::on_idle`](crate::Actor::on_idle).
    ///
    /// Streams are owned by the runtime — their internal state (timer schedules,
    /// channel buffers, etc.) survives across runtime-loop iterations, so a
    /// stream like [`IntervalStream`](https://docs.rs/tokio-stream) fires reliably even
    /// when the surrounding `select!` arm is cancelled by a higher-priority
    /// branch. This is the chief reason to prefer subscriptions over open-coded
    /// idle loops.
    ///
    /// **Do not capture a strong `ActorRef` of this same actor inside the
    /// stream.** Because the runtime task owns the stream, a stream that owns
    /// a strong self-reference forms a permanent keep-alive cycle: dropping
    /// every external `ActorRef` then never terminates the actor (the
    /// ref-drop shutdown path can't fire), and once the last external ref is
    /// gone there is no handle left to call [`stop`](Self::stop)/[`kill`](Self::kill)
    /// with — the task leaks for the life of the runtime. Capture an
    /// [`ActorWeak`] (via [`downgrade`](Self::downgrade)) and upgrade per
    /// event instead.
    ///
    /// Subscription can be called any number of times, from any context with
    /// access to an [`ActorRef`] — typically from [`Actor::on_start`] for the
    /// initial sources, and from message handlers to attach additional sources
    /// dynamically.
    ///
    /// This method is synchronous and never awaits. It uses [`try_send`] under
    /// the hood so that subscriptions inside `on_start` cannot deadlock the
    /// runtime: at that moment the lifecycle is still awaiting `on_start`, so
    /// the subscribe channel's receiver is not yet being polled and any
    /// `.await` would block forever. The bounded buffer (capacity
    /// [`IDLE_SUBSCRIBE_CHANNEL_CAPACITY`](crate::IDLE_SUBSCRIBE_CHANNEL_CAPACITY)
    /// by default, configurable via
    /// [`SpawnOptions::with_idle_capacity`](crate::SpawnOptions::with_idle_capacity))
    /// absorbs bursts; an explicit `Err` is returned if it is exceeded.
    ///
    /// [`try_send`]: tokio::sync::mpsc::Sender::try_send
    ///
    /// # Errors
    ///
    /// Every failure returns an [`IdleSubscribeError`] that hands the stream
    /// back to the caller (via
    /// [`take_stream`](IdleSubscribeError::take_stream) /
    /// [`into_parts`](IdleSubscribeError::into_parts)), so an exclusive,
    /// non-reconstructible source (e.g. the only receiver of a data channel)
    /// is never silently destroyed.
    /// The carried [`error`](IdleSubscribeError::error) is one of:
    ///
    /// - [`Error::IdleChannelNotEnabled`] when the actor was spawned without
    ///   [`SpawnOptions::with_idle`](crate::SpawnOptions::with_idle). The idle channel is
    ///   **off by default**; enable it explicitly to use `on_idle`. This is a configuration
    ///   error and is terminal.
    /// - [`Error::ChannelFull`] when the bounded subscribe buffer is at capacity.
    ///   This is transient ([`Error::is_retryable`] returns `true`) **only for
    ///   callers outside this actor** — the buffer drains exclusively between
    ///   the actor's own handler invocations, so retrying in a loop from inside
    ///   `on_start` or one of this actor's handlers can never succeed (see
    ///   [`Error::ChannelFull`] for the livelock hazard). Instead, spawn with a
    ///   larger [`with_idle_capacity`](crate::SpawnOptions::with_idle_capacity),
    ///   merge sources into one stream before subscribing, or batch
    ///   subscriptions across separate handler invocations.
    /// - [`Error::Send`] when the actor has stopped or is stopping (channel closed) — terminal.
    ///   The subscribe channel is closed as soon as the actor *begins* stopping
    ///   (graceful stop, kill, or an `on_idle` failure), so most termination-racing
    ///   calls fail here rather than succeed.
    ///
    /// # Ok is "accepted", not "installed"
    ///
    /// `Ok(())` means the stream was enqueued for installation. A call that
    /// races the very start of the actor's shutdown can still return `Ok` for
    /// a stream that is never polled — it is discarded (and its drop runs)
    /// when the actor finishes stopping, or by this call if the actor already
    /// has. The shutdown drain logs the count of those it discards at debug
    /// level.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// // Inside `on_start`:
    /// actor_ref.subscribe_idle(
    ///     tokio_stream::wrappers::IntervalStream::new(
    ///         tokio::time::interval(std::time::Duration::from_secs(1))
    ///     ).map(|_| Tick)
    /// )?;
    /// ```
    pub fn subscribe_idle<S>(&self, stream: S) -> std::result::Result<(), IdleSubscribeError<T>>
    where
        S: Stream<Item = T::IdleEvent> + Send + 'static,
    {
        let boxed: IdleEventStream<T> = stream.boxed();

        let Some(idle_subscribe) = self.inner.mailbox.idle_subscribe() else {
            warn!("subscribe_idle called on actor without an idle channel");
            return Err(IdleSubscribeError::new(
                Error::IdleChannelNotEnabled {
                    identity: self.identity(),
                },
                boxed,
            ));
        };

        // `try_send` hands the stream back on failure; thread it through to
        // the caller instead of dropping it — idle streams often wrap
        // exclusive resources that cannot be reconstructed for a retry.
        //
        // The channel's item type does not name `T::IdleEvent` (see
        // `ErasedIdleStream`), so the stream is boxed as `dyn Any` here and
        // unboxed by the runtime loop, or right below when the send fails.
        idle_subscribe.try_send(Box::new(boxed)).map_err(|e| {
            let (error, stream) = match e {
                mpsc::error::TrySendError::Full(stream) => (
                    Error::ChannelFull {
                        identity: self.identity(),
                        channel: Channel::IdleSubscribe,
                    },
                    stream,
                ),
                mpsc::error::TrySendError::Closed(stream) => (
                    Error::Send {
                        identity: self.identity(),
                        details: "Idle subscribe channel closed (actor has stopped or is stopping)",
                    },
                    stream,
                ),
            };
            IdleSubscribeError::new(error, crate::actor::unerase_idle_stream::<T>(stream))
        })
    }

    /// Sends a message to the actor without awaiting a reply (fire-and-forget).
    ///
    /// The message is sent to the actor's mailbox for processing.
    /// This method returns once the message is admitted into the mailbox —
    /// **when the mailbox is full, it waits for space** rather than returning
    /// an error (use [`tell_with_timeout`](Self::tell_with_timeout) for a
    /// bounded wait).
    ///
    /// Type safety: Only messages that the actor `T` can handle via [`Message<M>`] trait are accepted.
    ///
    /// # Deadlock warning (self-send)
    ///
    /// Calling this on the actor's **own** `ActorRef` from inside one of its
    /// handlers or lifecycle hooks while its mailbox is full is an
    /// unrecoverable deadlock: the only consumer of the mailbox is the actor's
    /// runtime loop, which is parked awaiting that very handler, so admission
    /// can never succeed and [`kill`](Self::kill) cannot interrupt the wait.
    /// With the `deadlock-detection` feature enabled this panics immediately
    /// instead of hanging, even if the caller bounds the wait with an outer
    /// `timeout` or `select!`. Prefer [`tell_with_timeout`](Self::tell_with_timeout)
    /// (bounded, recoverable) or send from a spawned task.
    #[cfg_attr(feature = "tracing", tracing::instrument(
        level = "debug",
        name = "actor_tell",
        fields(
            actor_id = %self.identity(),
            message_type = %std::any::type_name::<M>()
        ),
        skip(self, msg)
    ))]
    pub async fn tell<M>(&self, msg: M) -> Result<()>
    where
        M: Send + 'static,
        T: Message<M>,
    {
        let payload = crate::erase_payload::<T, M>(msg);
        self.inner
            .tell(payload, std::any::type_name::<M>(), true)
            .await
    }
}

/// Send paths that do not depend on the actor type or the message type.
///
/// [`ActorRef::tell`] and [`ActorRef::ask`] box the message into a
/// `dyn PayloadHandler` and forward here. Because the bodies are not generic,
/// they are not compiled again for every (actor, message) pair. They are `async`,
/// so rustc still emits a copy in each codegen unit that awaits them.
impl ActorRefInner {
    /// Admits an already-boxed `tell` payload into the mailbox.
    ///
    /// `message_type` is the type name of the boxed message, for dead-letter
    /// records.
    ///
    /// `detect_self_deadlock` arms the deadlock-detection check for unbounded
    /// admission waits: a no-timeout tell issued from inside this actor's own
    /// handler while its mailbox is full can never be admitted (the loop that
    /// would free a slot is parked awaiting that very handler), so under the
    /// `deadlock-detection` feature it panics instead of hanging forever.
    /// `tell_with_timeout` passes `false` — its admission wait is bounded by
    /// the caller's timeout and therefore recoverable, not a deadlock.
    async fn tell(
        self: &Arc<Self>,
        payload: Box<dyn crate::PayloadHandler>,
        message_type: &'static str,
        detect_self_deadlock: bool,
    ) -> Result<()> {
        #[cfg(not(feature = "deadlock-detection"))]
        let _ = detect_self_deadlock;

        let envelope = MailboxMessage::Envelope {
            payload,
            reply_channel: None,         // reply_channel is None for tell
            actor_ref: Arc::clone(self), // Include the actor ref for context
            ask_edge: Default::default(),
        };

        debug!("Sending tell message (fire-and-forget)");

        // Deadlock detection: probe admission first so a full mailbox is
        // observable before committing to an unbounded wait. `Closed` falls
        // through to `send().await`, which fails fast on the standard error
        // path below.
        #[cfg(feature = "deadlock-detection")]
        let envelope = match self.mailbox.regular().try_send(envelope) {
            Ok(()) => {
                debug!("Tell message sent successfully");
                return Ok(());
            }
            Err(mpsc::error::TrySendError::Full(env)) => {
                if detect_self_deadlock {
                    self.panic_if_self_send_on_full("tell");
                }
                env
            }
            Err(mpsc::error::TrySendError::Closed(env)) => env,
        };

        // The binding keeps the message until the loss is recorded: its `Drop`
        // can panic. `.await.is_err()` would drop it first.
        let result = if let Err(_unsent) = self.mailbox.regular().send(envelope).await {
            crate::dead_letter::record_erased(
                self.id,
                crate::dead_letter::DeadLetterReason::ActorStopped,
                Operation::Tell,
                message_type,
            );
            Err(Error::Send {
                identity: self.id,
                details: "Mailbox channel closed",
            })
        } else {
            Ok(())
        };

        match &result {
            Ok(_) => debug!("Tell message sent successfully"),
            Err(e) => warn!(error = %e, "Failed to send tell message"),
        }

        result
    }

    /// Deadlock-detection helper: panics when an admission wait without a
    /// timeout of its own is attempted on this actor's own full mailbox from
    /// inside one of its own handlers or lifecycle hooks. The mailbox's only
    /// consumer is the actor's runtime loop, which is parked awaiting the very
    /// code making this call — the wait can never be satisfied and `kill()`
    /// cannot interrupt it. A bound the caller puts around the call (an outer
    /// `timeout` or `select!`) is not visible here, so that call panics too.
    #[cfg(feature = "deadlock-detection")]
    fn panic_if_self_send_on_full(&self, operation: &str) {
        let is_self = crate::CURRENT_ACTOR
            .try_with(|id| id.id == self.id.id)
            .unwrap_or(false);
        if is_self {
            let prefix = crate::DEADLOCK_PANIC_PREFIX;
            panic!(
                "{prefix}: {operation} to self on a full mailbox from inside actor {}'s \
                 own handler or lifecycle hook.\n\
                 The mailbox's only consumer is this actor's runtime loop, which is parked \
                 awaiting the current handler, so admission can never succeed and kill() cannot \
                 interrupt the wait. Use tell_with_timeout, a larger mailbox capacity, or send \
                 from a spawned task.",
                self.id
            );
        }
    }

    /// Sends an already-boxed `ask` payload and waits for the reply, which is
    /// returned still boxed; the caller downcasts it to the reply type.
    ///
    /// `message_type` is the type name of the boxed message, for dead-letter
    /// records. `operation` is described on `ActorRef::ask_inner`.
    async fn ask(
        self: &Arc<Self>,
        payload: Box<dyn crate::PayloadHandler>,
        message_type: &'static str,
        operation: Operation,
    ) -> Result<Box<dyn std::any::Any + Send>> {
        // Deadlock detection: register this `ask` as a wait-for edge and hold
        // the guard until the reply is received (or this future is dropped).
        // Panics if it would close an ask cycle. The envelope carries a token
        // so the callee removes the edge the moment it sends the reply —
        // waiting for this future to resume would leave a stale-edge window
        // that produces false-positive cycle panics.
        #[cfg(feature = "deadlock-detection")]
        let _guard = crate::register_ask_edge(self.id, operation.as_str());
        #[cfg(feature = "deadlock-detection")]
        let ask_edge = _guard.as_ref().map(|g| g.token());
        #[cfg(not(feature = "deadlock-detection"))]
        let ask_edge = ();

        let (reply_tx, reply_rx) = oneshot::channel();
        let envelope = MailboxMessage::Envelope {
            payload,
            reply_channel: Some(reply_tx),
            actor_ref: Arc::clone(self), // Include the actor ref for context
            ask_edge,
        };

        debug!("Sending ask message and waiting for reply");

        // Dropped after the record, see `tell`.
        if let Err(_unsent) = self.mailbox.regular().send(envelope).await {
            crate::dead_letter::record_erased(
                self.id,
                crate::dead_letter::DeadLetterReason::ActorStopped,
                operation,
                message_type,
            );

            warn!("Failed to send ask message: mailbox channel closed");

            return Err(Error::Send {
                identity: self.id,
                details: "Mailbox channel closed",
            });
        }

        match reply_rx.await {
            Ok(reply_any) => {
                // Logged on receipt, before the caller downcasts the reply.
                // The downcast cannot fail for a reply produced by the handler
                // the typed `ask` selected, so this still means success.
                debug!("Ask reply received successfully");
                Ok(reply_any)
            }
            Err(_recv_err) => {
                crate::dead_letter::record_erased(
                    self.id,
                    crate::dead_letter::DeadLetterReason::ReplyDropped,
                    operation,
                    message_type,
                );

                warn!("Ask reply channel closed unexpectedly");
                Err(Error::Receive {
                    identity: self.id,
                    details: "Reply channel closed unexpectedly",
                })
            }
        }
    }

    /// Builds the error for an `ask` reply whose boxed value is not of the
    /// expected reply type, and logs it. Out of line and non-generic so the
    /// log callsite is not repeated in every `ask` instantiation.
    #[cold]
    #[inline(never)]
    fn reply_downcast_failed(&self, expected_type: &'static str) -> Error {
        warn!(
            expected_type = %expected_type,
            "Ask reply type downcast failed"
        );
        Error::Downcast {
            identity: self.id,
            expected_type,
        }
    }
}

impl<T: Actor> ActorRef<T> {
    /// Sends a message to the actor without awaiting a reply (fire-and-forget) with a timeout.
    ///
    /// Similar to [`ActorRef::tell`], but allows specifying a timeout for the send operation.
    /// The message is sent to the actor's mailbox, and this method will return once
    /// the message is sent or timeout if the send operation doesn't complete
    /// within the specified duration.
    ///
    /// # Panics
    ///
    /// When polled outside a Tokio runtime ([`tell`](Self::tell) works there),
    /// or in a runtime built **without a time driver** (no `enable_time()` /
    /// `enable_all()`): this method arms a [`tokio::time::timeout`], which
    /// panics when no timer is available.
    #[cfg_attr(feature = "tracing", tracing::instrument(
        level = "debug",
        name = "actor_tell_with_timeout",
        fields(
            actor_id = %self.identity(),
            message_type = %std::any::type_name::<M>(),
            timeout_ms = timeout.as_millis()
        ),
        skip(self, msg)
    ))]
    pub async fn tell_with_timeout<M>(&self, msg: M, timeout: Duration) -> Result<()>
    where
        T: Message<M>,
        M: Send + 'static,
    {
        debug!(
            timeout_ms = timeout.as_millis(),
            "Sending tell message with timeout"
        );

        // `detect_self_deadlock = false`: a full-mailbox self-send through this
        // method is bounded by `timeout` and resolves as a recoverable
        // `Error::Timeout`, so it is not a deadlock.
        let payload = crate::erase_payload::<T, M>(msg);
        let send = self.inner.tell(payload, std::any::type_name::<M>(), false);
        let result = tokio::time::timeout(timeout, send).await.map_err(|_| {
            crate::dead_letter::record::<M>(
                self.identity(),
                crate::dead_letter::DeadLetterReason::Timeout,
                Operation::Tell,
            );
            Error::Timeout {
                identity: self.identity(),
                timeout,
                operation: Operation::Tell,
            }
        })?;

        match &result {
            Ok(_) => debug!("Tell with timeout completed successfully"),
            Err(e) => warn!(error = %e, "Tell with timeout failed"),
        }

        result
    }

    /// Sends a message to the actor and awaits a reply.
    ///
    /// The message is sent to the actor's mailbox, and this method will wait for
    /// the actor to process the message and send a reply.
    ///
    /// Type safety: The return type `R` is automatically inferred from the [`Message<M>`] trait
    /// implementation, ensuring compile-time type safety for replies.
    ///
    /// # Deadlock warning (self-ask)
    ///
    /// Calling this on the actor's **own** `ActorRef` from inside one of its
    /// handlers or lifecycle hooks is an unrecoverable deadlock — and unlike a
    /// self-[`tell`](Self::tell), which only deadlocks on a *full* mailbox,
    /// this one deadlocks **even when the mailbox is empty**. The envelope is
    /// admitted fine, but the only thing that could dequeue it and produce the
    /// reply is the actor's runtime loop, which is parked awaiting the very
    /// handler making this call. [`kill`](Self::kill) cannot interrupt it
    /// either: the terminate signal is only polled once control returns to that
    /// loop. Use [`tell`](Self::tell), or send from a spawned task.
    ///
    /// # Panics
    ///
    /// With the `deadlock-detection` feature enabled, a self-ask (and any
    /// `ask` cycle that routes back into the calling actor) panics immediately
    /// instead of hanging, provided every `ask` in the cycle is made by a
    /// handler or lifecycle hook itself: one made inside a task it spawned
    /// (`tokio::spawn`, `spawn_blocking`) is not tracked. The detector cannot see
    /// an outer `select!` or `timeout`, so an `ask` in a cycle panics even if one
    /// of them would have ended the wait. Without the feature this method does
    /// not panic by itself.
    ///
    /// With or without it, a panic in the `Drop` of a message that this call
    /// itself discards propagates to the caller.
    #[cfg_attr(feature = "tracing", tracing::instrument(
        level = "debug",
        name = "actor_ask",
        fields(
            actor_id = %self.identity(),
            message_type = %std::any::type_name::<M>(),
            reply_type = %std::any::type_name::<T::Reply>()
        ),
        skip(self, msg)
    ))]
    pub async fn ask<M>(&self, msg: M) -> Result<T::Reply>
    where
        T: Message<M>,
        M: Send + 'static,
        T::Reply: Send + 'static,
    {
        self.ask_inner(msg, Operation::Ask).await
    }

    /// Shared implementation of [`ask`](Self::ask) and the `blocking_ask`
    /// fast path. `operation` labels dead letters, deadlock-detection edges,
    /// and [`Error::Timeout`] so the reported operation always matches the
    /// public API the caller actually invoked, regardless of execution path.
    async fn ask_inner<M>(&self, msg: M, operation: Operation) -> Result<T::Reply>
    where
        T: Message<M>,
        M: Send + 'static,
        T::Reply: Send + 'static,
    {
        let reply_any = self
            .inner
            .ask(
                crate::erase_payload::<T, M>(msg),
                std::any::type_name::<M>(),
                operation,
            )
            .await?;
        match reply_any.downcast::<T::Reply>() {
            Ok(reply) => Ok(*reply),
            Err(_) => Err(self
                .inner
                .reply_downcast_failed(std::any::type_name::<T::Reply>())),
        }
    }

    /// Sends a message to the actor and awaits a reply with a timeout.
    ///
    /// Similar to [`ActorRef::ask`], but allows specifying a timeout for the operation.
    /// The message is sent to the actor's mailbox, and this method will wait for
    /// the actor to process the message and send a reply, or timeout if the reply
    /// doesn't arrive within the specified duration.
    ///
    /// The timeout only ends the caller's wait. If the deadline passes after the
    /// message was admitted to the mailbox, the actor still processes it and the
    /// reply is discarded, so retrying on [`Error::Timeout`] runs the handler
    /// again — retry only idempotent messages.
    ///
    /// # Self-ask stalls for the whole timeout
    ///
    /// Calling this on the actor's **own** `ActorRef` from inside one of its
    /// handlers or lifecycle hooks wedges the actor for the entire `timeout` —
    /// and unlike a self-[`tell_with_timeout`](Self::tell_with_timeout), which
    /// only stalls on a *full* mailbox, this one stalls **even when the mailbox
    /// is empty**. The envelope is admitted fine, but the only thing that could
    /// dequeue it and produce the reply is the actor's runtime loop, which is
    /// parked awaiting the very handler making this call, so nothing can make
    /// progress until the deadline elapses. [`kill`](Self::kill) is likewise
    /// only observed once control returns to that loop.
    ///
    /// Unlike a plain self-[`ask`](Self::ask) this is *not* a deadlock: the
    /// deadline fires, the handler gets [`Error::Timeout`] and returns, and the
    /// loop resumes — matching how [`tell_with_timeout`](Self::tell_with_timeout)
    /// treats a bounded self-send. Prefer
    /// [`tell_with_timeout`](Self::tell_with_timeout), or send from a spawned
    /// task, to avoid the stall entirely.
    ///
    /// # Panics
    ///
    /// - With the `deadlock-detection` feature enabled, a self-ask (and any
    ///   `ask` cycle that routes back into the calling actor and is tracked,
    ///   see [`ask`](Self::ask)) panics immediately instead of stalling.
    /// - Independently of that feature, when polled outside a Tokio runtime
    ///   ([`ask`](Self::ask) works there), or in a runtime built **without a
    ///   time driver** (no `enable_time()` / `enable_all()`): this method arms
    ///   a [`tokio::time::timeout`], which panics when no timer is available.
    #[cfg_attr(feature = "tracing", tracing::instrument(
        level = "debug",
        name = "actor_ask_with_timeout",
        fields(
            actor_id = %self.identity(),
            message_type = %std::any::type_name::<M>(),
            reply_type = %std::any::type_name::<T::Reply>(),
            timeout_ms = timeout.as_millis()
        ),
        skip(self, msg)
    ))]
    pub async fn ask_with_timeout<M>(&self, msg: M, timeout: Duration) -> Result<T::Reply>
    where
        T: Message<M>,
        M: Send + 'static,
        T::Reply: Send + 'static,
    {
        self.ask_timeout_inner(msg, timeout, Operation::Ask, Timer::Runtime)
            .await
    }

    /// Shared implementation of [`ask_with_timeout`](Self::ask_with_timeout)
    /// and `blocking_ask` with a timeout. See [`ask_inner`](Self::ask_inner)
    /// for the role of `operation`.
    async fn ask_timeout_inner<M>(
        &self,
        msg: M,
        timeout: Duration,
        operation: Operation,
        timer: Timer,
    ) -> Result<T::Reply>
    where
        T: Message<M>,
        M: Send + 'static,
        T::Reply: Send + 'static,
    {
        debug!(
            timeout_ms = timeout.as_millis(),
            "Sending ask message with timeout"
        );

        // Pinned here to store it once. The block drops it before the record.
        let outcome = {
            let send_and_wait = std::pin::pin!(self.ask_inner(msg, operation));
            timer.timeout(timeout, send_and_wait).await
        };
        let result = outcome.map_err(|_| {
            crate::dead_letter::record::<M>(
                self.identity(),
                crate::dead_letter::DeadLetterReason::Timeout,
                operation,
            );
            Error::Timeout {
                identity: self.identity(),
                timeout,
                operation,
            }
        })?;

        match &result {
            Ok(_) => debug!("Ask with timeout completed successfully"),
            Err(e) => warn!(error = %e, "Ask with timeout failed"),
        }

        result
    }

    /// Sends a message through the priority channel without awaiting a reply (fire-and-forget).
    ///
    /// The priority channel bypasses the regular mailbox queue: at every iteration of the
    /// actor's runtime loop it is polled with higher priority than the regular mailbox,
    /// but lower priority than the `kill()` (terminate) signal. This is intended for short,
    /// infrequent control-plane messages such as health checks or pause/resume signals.
    ///
    /// `timeout` is **mandatory** and applies to the admission of the message into the
    /// priority channel. The priority channel has a fixed capacity of 1, so a wedged
    /// actor would otherwise block the sender indefinitely; the timeout makes that
    /// failure mode visible.
    ///
    /// # Errors
    ///
    /// - [`Error::PriorityChannelNotEnabled`] if the actor was spawned without
    ///   [`SpawnOptions::with_priority`](crate::SpawnOptions::with_priority).
    ///   This is a configuration error and is **not** recorded as a dead letter.
    /// - [`Error::Send`] if the priority channel is closed (recorded as a dead letter):
    ///   the actor has stopped, or is stopping gracefully, which closes this channel
    ///   before `on_stop` runs.
    /// - [`Error::Timeout`] if admission did not complete within `timeout` (recorded as
    ///   a dead letter).
    ///
    /// # Panics
    ///
    /// When the priority channel is enabled and this is polled outside a Tokio
    /// runtime, or in a runtime built **without a time driver** (no
    /// `enable_time()` / `enable_all()`): this method arms a
    /// [`tokio::time::timeout`], which panics when no timer is available.
    #[cfg_attr(feature = "tracing", tracing::instrument(
        level = "debug",
        name = "actor_tell_priority",
        fields(
            actor_id = %self.identity(),
            message_type = %std::any::type_name::<M>(),
            timeout_ms = timeout.as_millis()
        ),
        skip(self, msg)
    ))]
    pub async fn tell_priority<M>(&self, msg: M, timeout: Duration) -> Result<()>
    where
        M: Send + 'static,
        T: Message<M>,
    {
        let Some(priority) = self.inner.mailbox.priority() else {
            warn!("tell_priority called on actor without a priority channel");
            return Err(Error::PriorityChannelNotEnabled {
                identity: self.identity(),
            });
        };

        let envelope = MailboxMessage::Envelope {
            payload: crate::erase_payload::<T, M>(msg),
            reply_channel: None,
            actor_ref: self.inner.clone(),
            ask_edge: Default::default(),
        };

        debug!(
            timeout_ms = timeout.as_millis(),
            "Sending priority tell message"
        );

        let send_fut = priority.send(envelope);
        let result = match tokio::time::timeout(timeout, send_fut).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => {
                crate::dead_letter::record::<M>(
                    self.identity(),
                    crate::dead_letter::DeadLetterReason::ActorStopped,
                    Operation::TellPriority,
                );
                Err(Error::Send {
                    identity: self.identity(),
                    details: "Priority channel closed",
                })
            }
            Err(_) => {
                crate::dead_letter::record::<M>(
                    self.identity(),
                    crate::dead_letter::DeadLetterReason::Timeout,
                    Operation::TellPriority,
                );
                Err(Error::Timeout {
                    identity: self.identity(),
                    timeout,
                    operation: Operation::TellPriority,
                })
            }
        };

        match &result {
            Ok(_) => debug!("Priority tell message sent successfully"),
            Err(e) => warn!(error = %e, "Priority tell failed"),
        }

        result
    }

    /// Sends a message through the priority channel and awaits a typed reply.
    ///
    /// `timeout` is **mandatory** and applies to the entire round-trip (admission into
    /// the priority channel plus reply wait). The reply travels through a dedicated
    /// `oneshot` channel separate from the priority slot, so a single in-flight priority
    /// message does not block another `ask_priority` from issuing a fresh request as
    /// soon as the actor pulls the previous one off the channel.
    ///
    /// The timeout only ends the caller's wait. If the deadline passes after the
    /// message was admitted to the priority channel, the actor still processes it
    /// and the reply is discarded, so retrying on [`Error::Timeout`] runs the
    /// handler again — retry only idempotent messages.
    ///
    /// # Errors
    ///
    /// - [`Error::PriorityChannelNotEnabled`] if the actor was spawned without the
    ///   priority channel enabled (not recorded as a dead letter).
    /// - [`Error::Send`] if the priority channel is closed (recorded as a dead letter):
    ///   the actor has stopped, or is stopping gracefully, which closes this channel
    ///   before `on_stop` runs.
    /// - [`Error::Timeout`] if the round-trip did not complete within `timeout`
    ///   (recorded as a dead letter).
    /// - [`Error::Receive`] if the reply channel was dropped before a response arrived
    ///   (recorded as a dead letter).
    /// - [`Error::Downcast`] if the handler returned a value of an unexpected type.
    ///
    /// # Panics
    ///
    /// - With the `deadlock-detection` feature enabled, a self-ask (and any
    ///   `ask` cycle that routes back into the calling actor and is tracked,
    ///   see [`ask`](Self::ask)) through the priority channel panics
    ///   immediately instead of stalling for `timeout`. If the channel is
    ///   already closed, the call returns [`Error::Send`] instead.
    /// - When the priority channel is enabled and this is polled outside a
    ///   Tokio runtime, or in a runtime built **without a time driver** (no
    ///   `enable_time()` / `enable_all()`): this method arms a
    ///   [`tokio::time::timeout`], which panics when no timer is available.
    #[cfg_attr(feature = "tracing", tracing::instrument(
        level = "debug",
        name = "actor_ask_priority",
        fields(
            actor_id = %self.identity(),
            message_type = %std::any::type_name::<M>(),
            reply_type = %std::any::type_name::<T::Reply>(),
            timeout_ms = timeout.as_millis()
        ),
        skip(self, msg)
    ))]
    pub async fn ask_priority<M>(&self, msg: M, timeout: Duration) -> Result<T::Reply>
    where
        T: Message<M>,
        M: Send + 'static,
        T::Reply: Send + 'static,
    {
        self.ask_priority_inner(msg, timeout, Operation::AskPriority, Timer::Runtime)
            .await
    }

    /// Shared implementation of [`ask_priority`](Self::ask_priority) and
    /// [`blocking_ask_priority`](Self::blocking_ask_priority). `operation`
    /// labels dead letters, deadlock-detection edges, and [`Error::Timeout`]
    /// so the reported operation always matches the public API the caller
    /// actually invoked, regardless of execution path.
    async fn ask_priority_inner<M>(
        &self,
        msg: M,
        timeout: Duration,
        operation: Operation,
        timer: Timer,
    ) -> Result<T::Reply>
    where
        T: Message<M>,
        M: Send + 'static,
        T::Reply: Send + 'static,
    {
        let Some(priority) = self.inner.mailbox.priority() else {
            warn!("ask_priority called on actor without a priority channel");
            return Err(Error::PriorityChannelNotEnabled {
                identity: self.identity(),
            });
        };

        // Deadlock detection: a priority ask still parks the calling actor's
        // message loop while it awaits the reply, so a cycle through the priority
        // channel stalls just like a regular `ask` (here bounded by `timeout`).
        // Register the edge before sending and hold the guard across the wait so
        // the cycle is detected immediately instead of only timing out.
        //
        // A graceful stop closes the priority channel before `on_stop` runs. The
        // send below then fails without waiting, so it cannot close a cycle.
        #[cfg(feature = "deadlock-detection")]
        let _guard = if priority.is_closed() {
            None
        } else {
            crate::register_ask_edge(self.identity(), operation.as_str())
        };
        #[cfg(feature = "deadlock-detection")]
        let ask_edge = _guard.as_ref().map(|g| g.token());
        #[cfg(not(feature = "deadlock-detection"))]
        let ask_edge = ();

        let send_and_wait = async {
            let (reply_tx, reply_rx) = oneshot::channel();
            let envelope = MailboxMessage::Envelope {
                payload: crate::erase_payload::<T, M>(msg),
                reply_channel: Some(reply_tx),
                actor_ref: self.inner.clone(),
                ask_edge,
            };

            // Dropped after the record, see `ActorRefInner::tell`.
            if let Err(mut unsent) = priority.send(envelope).await {
                // The edge goes before the record: the wait is over, and the
                // actor's `on_stop` may be asking the caller by now.
                if let MailboxMessage::Envelope { ask_edge, .. } = &mut unsent.0 {
                    *ask_edge = Default::default();
                }
                crate::dead_letter::record::<M>(
                    self.identity(),
                    crate::dead_letter::DeadLetterReason::ActorStopped,
                    operation,
                );
                return Err(Error::Send {
                    identity: self.identity(),
                    details: "Priority channel closed",
                });
            }

            match reply_rx.await {
                Ok(reply_any) => match reply_any.downcast::<T::Reply>() {
                    Ok(reply) => Ok(*reply),
                    Err(_) => Err(self
                        .inner
                        .reply_downcast_failed(std::any::type_name::<T::Reply>())),
                },
                Err(_) => {
                    crate::dead_letter::record::<M>(
                        self.identity(),
                        crate::dead_letter::DeadLetterReason::ReplyDropped,
                        operation,
                    );
                    Err(Error::Receive {
                        identity: self.identity(),
                        details: "Reply channel closed unexpectedly",
                    })
                }
            }
        };

        // Pinned in a block for the reasons given in `ask_timeout_inner`.
        let outcome = {
            let send_and_wait = std::pin::pin!(send_and_wait);
            timer.timeout(timeout, send_and_wait).await
        };
        // The wait is over, so the edge goes before the record here as well.
        #[cfg(feature = "deadlock-detection")]
        drop(_guard);
        match outcome {
            Ok(inner) => inner,
            Err(_) => {
                crate::dead_letter::record::<M>(
                    self.identity(),
                    crate::dead_letter::DeadLetterReason::Timeout,
                    operation,
                );
                Err(Error::Timeout {
                    identity: self.identity(),
                    timeout,
                    operation,
                })
            }
        }
    }

    /// Blocking equivalent of [`tell_priority`](Self::tell_priority). `timeout` is
    /// mandatory for the same reason as the async version.
    ///
    /// # Execution paths
    ///
    /// - **Priority slot empty (every context)**: a lock-free `try_send`
    ///   admits the message immediately — no blocking, no thread spawn, no
    ///   `block_in_place`.
    /// - **Priority slot full, any thread in the context of a multi-thread
    ///   Tokio runtime** (a worker, including `async fn`, a `block_on` driver,
    ///   or a `spawn_blocking` thread): awaits admission on this thread, inside
    ///   [`tokio::task::block_in_place`]. This thread also keeps the deadline,
    ///   which therefore does not depend on the caller's runtime.
    /// - **Priority slot full, any other context that may block** (no
    ///   runtime, or a `spawn_blocking` thread of a `current_thread`
    ///   runtime): spawns a short-lived dedicated thread with a temporary
    ///   single-thread runtime to await admission with the timeout. Contexts
    ///   that may *not* block panic instead — see [§ Panics](#panics).
    ///
    /// # Worker-pool caveat
    ///
    /// With a full priority slot, a call made on a multi-thread runtime's worker
    /// holds that thread, and enough of them stop the whole runtime until a
    /// deadline passes; see the same section of [`blocking_ask`](Self::blocking_ask).
    /// Prefer [`tell_priority`](Self::tell_priority) from async code.
    ///
    /// # Panics
    ///
    /// The conditions below require a full priority slot — the `try_send`
    /// hot path never blocks and does not panic by itself. A panic in the `Drop`
    /// of a message discarded on that path propagates to the caller. The async
    /// counterpart is [`tell_priority`](Self::tell_priority).
    ///
    #[doc = include_str!("doc/blocking_panics.md")]
    ///
    /// # Deadlock warning
    ///
    /// Never call this (or any `blocking_*` method) from inside the actor's own
    /// message handler — directly on `self`, or transitively via a cycle that
    /// routes back into this actor. If the priority slot is full, the call parks
    /// the actor's message loop synchronously for the whole `timeout` while
    /// waiting for admission that only that same loop could make room for; the
    /// call then fails with [`Error::Timeout`] and the loop resumes. `kill()` is
    /// not observed until then (note that `deadlock-detection` only tracks
    /// `ask` cycles, not `tell`). The async
    /// [`tell_priority`](Self::tell_priority) stalls in the same way; send from
    /// a spawned task that the handler does not await.
    pub fn blocking_tell_priority<M>(&self, msg: M, timeout: Duration) -> Result<()>
    where
        M: Send + 'static,
        T: Message<M>,
    {
        let Some(priority) = self.inner.mailbox.priority() else {
            return Err(Error::PriorityChannelNotEnabled {
                identity: self.identity(),
            });
        };

        let envelope = MailboxMessage::Envelope {
            payload: crate::erase_payload::<T, M>(msg),
            reply_channel: None,
            actor_ref: self.inner.clone(),
            ask_edge: Default::default(),
        };

        // Hot path (every context): the priority slot is empty — a single
        // lock-free `try_send` completes the call. In particular this skips
        // `block_in_place` on multi-thread-runtime workers, which migrates
        // the whole worker loop to another thread and back even when the
        // send itself is immediately ready.
        let envelope = match priority.try_send(envelope) {
            Ok(()) => return Ok(()),
            Err(mpsc::error::TrySendError::Closed(_)) => {
                crate::dead_letter::record::<M>(
                    self.identity(),
                    crate::dead_letter::DeadLetterReason::ActorStopped,
                    Operation::BlockingTellPriority,
                );
                warn!("Failed to send blocking priority tell: priority channel closed");
                return Err(Error::Send {
                    identity: self.identity(),
                    details: "Priority channel closed",
                });
            }
            Err(mpsc::error::TrySendError::Full(env)) => env,
        };

        // Priority slot occupied: await admission with the timeout.
        let identity = self.identity();
        let inner = Arc::clone(&self.inner);
        let admit = move |timer: Timer| async move {
            // Looked up again because `priority` borrows from `self`, and this
            // future may have to move to another thread.
            let priority = inner
                .mailbox
                .priority()
                .expect("an actor's priority channel is fixed at spawn");
            match timer.timeout(timeout, priority.send(envelope)).await {
                Ok(Ok(())) => {
                    debug!("Blocking priority tell message sent successfully");
                    Ok(())
                }
                Ok(Err(_)) => {
                    crate::dead_letter::record::<M>(
                        identity,
                        crate::dead_letter::DeadLetterReason::ActorStopped,
                        Operation::BlockingTellPriority,
                    );
                    warn!("Failed to send blocking priority tell: priority channel closed");
                    Err(Error::Send {
                        identity,
                        details: "Priority channel closed",
                    })
                }
                Err(_) => {
                    crate::dead_letter::record::<M>(
                        identity,
                        crate::dead_letter::DeadLetterReason::Timeout,
                        Operation::BlockingTellPriority,
                    );
                    warn!(
                        timeout_ms = timeout.as_millis(),
                        "Blocking priority tell timed out awaiting slot admission"
                    );
                    Err(Error::Timeout {
                        identity,
                        timeout,
                        operation: Operation::BlockingTellPriority,
                    })
                }
            }
        };

        // In a multi-thread runtime, wait on this thread; otherwise spawn a
        // dedicated one.
        match current_multi_thread_handle() {
            Some(_) => block_on_with_deadline(timeout, admit),
            None => run_blocking_with_runtime(
                identity,
                Operation::BlockingTellPriority,
                std::any::type_name::<M>(),
                "Priority blocking thread terminated unexpectedly",
                admit(Timer::Runtime),
            ),
        }
    }

    /// Blocking equivalent of [`ask_priority`](Self::ask_priority). `timeout` is
    /// mandatory for the same reason as the async version.
    ///
    /// # Execution paths
    ///
    /// - **Any thread in the context of a multi-thread Tokio runtime** (a worker,
    ///   including `async fn`, a `block_on` driver, or a `spawn_blocking` thread):
    ///   awaits the reply on this thread, inside
    ///   [`tokio::task::block_in_place`]. This thread also keeps the deadline,
    ///   which therefore does not depend on the caller's runtime.
    /// - **Any other context that may block** (no runtime, or a
    ///   `spawn_blocking` thread of a `current_thread` runtime): spawns a
    ///   short-lived dedicated thread with a temporary single-thread runtime
    ///   to await the reply with the timeout. Contexts that may *not* block
    ///   panic instead — see [§ Panics](#panics).
    ///
    /// # Worker-pool caveat
    ///
    /// A call made on a multi-thread runtime's worker holds that thread, and
    /// enough of them stop the whole runtime until a deadline passes; see the
    /// same section of [`blocking_ask`](Self::blocking_ask). Prefer
    /// [`ask_priority`](Self::ask_priority) from async code.
    ///
    /// # Panics
    ///
    /// These apply even when the priority slot has room — unlike the `tell`
    /// family there is no non-blocking fast path, because the reply must always
    /// be awaited. The async counterpart is
    /// [`ask_priority`](Self::ask_priority).
    ///
    /// - With the `deadlock-detection` feature enabled, a self-ask (and any
    ///   `ask` cycle that routes back into the calling actor and is tracked,
    ///   see [`ask`](Self::ask)) through the priority channel panics
    ///   immediately instead of stalling for `timeout`
    ///   (see the deadlock warning below). If the channel is already closed, the
    ///   call returns [`Error::Send`] instead.
    #[doc = include_str!("doc/blocking_panics.md")]
    ///
    /// # Deadlock warning
    ///
    /// Never call this (or any `blocking_*` method) from inside the actor's own
    /// message handler — directly on `self`, or transitively via a cycle that
    /// asks back into this actor. The call parks the actor's message loop
    /// synchronously for the whole `timeout` while waiting for a reply that only
    /// that same loop could produce; the call then fails with
    /// [`Error::Timeout`] and the loop resumes. `kill()` is not observed until
    /// then. Enable the `deadlock-detection` feature to turn such a cycle into
    /// an immediate panic instead. The async
    /// [`ask_priority`](Self::ask_priority) stalls in the same way; use
    /// [`tell`](Self::tell), or send from a spawned task that the handler does
    /// not await.
    pub fn blocking_ask_priority<M>(&self, msg: M, timeout: Duration) -> Result<T::Reply>
    where
        T: Message<M>,
        M: Send + 'static,
        T::Reply: Send + 'static,
    {
        if self.inner.mailbox.priority().is_none() {
            return Err(Error::PriorityChannelNotEnabled {
                identity: self.identity(),
            });
        }

        // Fast path: caller is inside a multi-thread runtime. Wait on this thread.
        if current_multi_thread_handle().is_some() {
            return block_on_with_deadline(timeout, |timer| {
                self.ask_priority_inner(msg, timeout, Operation::BlockingAskPriority, timer)
            });
        }

        let self_clone = self.clone();
        run_blocking_with_runtime(
            self.identity(),
            Operation::BlockingAskPriority,
            std::any::type_name::<M>(),
            "Priority blocking thread terminated unexpectedly",
            async move {
                self_clone
                    .ask_priority_inner(
                        msg,
                        timeout,
                        Operation::BlockingAskPriority,
                        Timer::Runtime,
                    )
                    .await
            },
        )
    }

    /// Sends an immediate termination signal to the actor.
    ///
    /// The actor stops as soon as it returns to its message loop: any messages still
    /// queued in the mailbox are discarded without being processed (the physical
    /// drain — and their dead-letter records — happens after `on_stop(killed = true)`
    /// returns), and the actor's final result indicates it was killed. With tokio
    /// older than 1.44, up to 256 idle events can still run before it stops; see
    /// "Priority relative to messages" in [`on_idle`](crate::Actor::on_idle).
    ///
    /// **Cooperative, not preemptive.** `kill()` cannot interrupt a message handler
    /// (or [`on_idle`](crate::Actor::on_idle)) that is *already executing* — the
    /// in-flight future runs until its next return before the terminate signal is
    /// observed. A handler blocked forever on an `.await`, or spinning in a
    /// synchronous/CPU-bound loop, therefore blocks `kill()` as well; the terminate
    /// signal is delivered but cannot be acted on until control returns to the loop.
    /// The same applies to [`on_start`](crate::Actor::on_start), only more so:
    /// [`spawn`](crate::spawn) hands out the `ActorRef` before `on_start` runs,
    /// but the runtime loop that observes terminate signals does not exist until
    /// `on_start` returns — a `kill()` issued while `on_start` awaits a resource
    /// that never arrives is enqueued yet never observed, `wait_stopped()` never
    /// resolves, and the `JoinHandle` never completes. Bound `on_start`'s own
    /// awaits with timeouts. Guard against all of these with timeouts on external
    /// operations, the `deadlock-detection` feature for `ask` cycles, and by
    /// isolating blocking work (e.g. `tokio::task::spawn_blocking` or a separate
    /// process).
    ///
    /// **First signal wins.** If a graceful stop is already in progress — the
    /// actor has dequeued a [`stop`](Self::stop) signal and is draining /
    /// running `on_stop(killed = false)` — a `kill()` arriving afterwards is
    /// enqueued but never observed: the actor completes the graceful stop and
    /// its result reports `killed: false`. Honoring the late kill would mean
    /// interrupting or re-running an `on_stop` that is already executing.
    ///
    /// This method is idempotent: a `Full` or `Closed` terminate channel is treated as
    /// "termination already in flight" — the desired terminal state is met either way.
    /// Both conditions are logged via `tracing::warn!` for diagnostics.
    #[cfg_attr(
        feature = "tracing",
        tracing::instrument(level = "info", name = "actor_kill", skip(self))
    )]
    pub fn kill(&self) {
        info!(actor_id = %self.identity(), "Killing actor");

        // Use the dedicated terminate_sender with try_send
        match self
            .inner
            .terminate_sender
            .try_send(ControlSignal::Terminate)
        {
            Ok(_) => {
                info!(
                    "Kill signal enqueued; takes effect when the actor next polls control \
                     signals (no effect if a graceful stop is already in progress)"
                );
            }
            Err(mpsc::error::TrySendError::Full(_)) => {
                // Another `kill()` has taken the only slot. Its signal is queued, or
                // about to be: see `ActorRefInner::kill_in_progress`.
                warn!("Failed to send Terminate to actor {}: terminate mailbox is full. Actor is likely already being terminated.", self.identity());
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                // The channel is closed; the actor is already stopped or has finished.
                warn!("Failed to send Terminate to actor {}: terminate mailbox closed. Actor might already be stopped.", self.identity());
            }
        }
    }

    /// Sends a graceful stop signal to the actor.
    ///
    /// The actor will process all messages currently in its mailbox and then stop.
    /// New messages sent after this call might be ignored or fail.
    /// The actor's final result will indicate normal completion.
    ///
    /// The returned future resolves once the stop signal is **enqueued**, not
    /// when the actor has finished stopping. Await the `JoinHandle` from
    /// [`spawn`](crate::spawn) or [`wait_stopped`](Self::wait_stopped) to
    /// observe completion. When the mailbox is full, this waits for space like
    /// [`tell`](Self::tell) does.
    ///
    /// This method is idempotent: a closed mailbox channel is treated as "stop already
    /// in flight" — the desired terminal state is met either way. The condition is
    /// logged via `tracing::warn!` for diagnostics. Conversely, a [`kill`](Self::kill)
    /// that arrives *after* the actor has begun this graceful stop is never observed
    /// (first signal wins; the result reports `killed: false`).
    ///
    /// # Deadlock warning (self-stop)
    ///
    /// Calling this on the actor's **own** `ActorRef` from inside one of its
    /// handlers or lifecycle hooks while its mailbox is full is an
    /// unrecoverable deadlock, identical to a full-mailbox self-[`tell`](Self::tell):
    /// the loop that would free a slot is parked awaiting that handler, and
    /// [`kill`](Self::kill) cannot interrupt it. With the `deadlock-detection`
    /// feature enabled this panics immediately instead of hanging, even if the
    /// caller bounds the wait with an outer `timeout` or `select!`.
    #[cfg_attr(
        feature = "tracing",
        tracing::instrument(level = "info", name = "actor_stop", skip(self))
    )]
    pub async fn stop(&self) {
        let stop_msg = MailboxMessage::StopGracefully(self.inner.clone());

        // Deadlock detection: probe admission first; see `ActorRefInner::tell`. A
        // `Closed` result falls through to `send().await`, which fails fast on
        // the standard already-stopped path below.
        #[cfg(feature = "deadlock-detection")]
        let stop_msg = match self.inner.mailbox.regular().try_send(stop_msg) {
            Ok(()) => {
                info!(actor_id = %self.identity(), "Actor stop signal sent successfully");
                return;
            }
            Err(mpsc::error::TrySendError::Full(m)) => {
                self.inner.panic_if_self_send_on_full("stop");
                m
            }
            Err(mpsc::error::TrySendError::Closed(m)) => m,
        };

        match self.inner.mailbox.regular().send(stop_msg).await {
            Ok(_) => {
                info!(actor_id = %self.identity(), "Actor stop signal sent successfully");
            }
            Err(_) => {
                // Mailbox channel is closed; the actor is already stopping or has stopped.
                warn!("Failed to send StopGracefully to actor {}: mailbox closed. Actor might already be stopped or stopping.", self.identity());
            }
        }
    }

    /// Synchronous version of [`ActorRef::tell`] that blocks until the message is sent.
    ///
    /// This method can be used from any thread that is allowed to block
    /// (non-async contexts, a `spawn_blocking` thread), and from within
    /// `async fn` on a multi-thread Tokio runtime. On a thread driving a
    /// `current_thread` runtime it succeeds only while the mailbox has room;
    /// see [§ Panics](#panics).
    ///
    /// # Execution paths
    ///
    /// - **Mailbox has room (every context)**: a lock-free `try_send` completes
    ///   the call immediately — no blocking, no thread spawn, no
    ///   `block_in_place`.
    /// - **Mailbox full, any thread in the context of a multi-thread Tokio
    ///   runtime** (a worker, including `async fn`, a `block_on` driver, or a
    ///   `spawn_blocking` thread): awaits admission on this thread, inside
    ///   [`tokio::task::block_in_place`]. With `timeout: Some(_)` this thread
    ///   also keeps the deadline, which therefore does not depend on the
    ///   caller's runtime.
    /// - **Mailbox full, `timeout: Some(_)`, any other context that may
    ///   block** (no runtime, or a `spawn_blocking` thread of a
    ///   `current_thread` runtime): spawns a short-lived dedicated thread with
    ///   a temporary single-thread runtime to await admission with the
    ///   timeout. Contexts that may *not* block panic instead — see
    ///   [§ Panics](#panics).
    /// - **Mailbox full, `timeout: None`, same blockable contexts**: uses
    ///   Tokio's `blocking_send` directly; blocks indefinitely until admitted.
    ///
    /// # Performance Considerations
    ///
    /// With room in the mailbox the call is sub-microsecond. With a full mailbox
    /// it waits until the message is admitted; a multi-thread runtime's worker
    /// also pays a few microseconds for `block_in_place`. Outside a multi-thread
    /// runtime, `Some(timeout)` additionally incurs:
    /// - **Thread creation**: ~50-200μs depending on the platform
    /// - **Tokio runtime creation**: ~1-10μs for a single-threaded runtime
    ///
    /// # Worker-pool caveat
    ///
    /// With a full mailbox, a call made on a multi-thread runtime's worker holds
    /// that thread, and enough of them stop the whole runtime until a deadline
    /// passes — with `timeout: None`, forever; see the same section of
    /// [`blocking_ask`](Self::blocking_ask). Prefer
    /// [`tell`](Self::tell) from async code.
    ///
    /// # Panics
    ///
    /// The conditions below require a full mailbox — the `try_send` hot path
    /// never blocks and does not panic by itself. A panic in the `Drop` of a
    /// message discarded on that path propagates to the caller. The async
    /// counterpart is [`tell`](Self::tell).
    ///
    #[doc = include_str!("doc/blocking_panics.md")]
    ///
    /// # Deadlock warning
    ///
    /// Never call this (or any `blocking_*` method) from inside the actor's own
    /// message handler — directly on `self`, or transitively via a cycle that
    /// routes back into this actor. If the target mailbox is full, the call
    /// parks the actor's message loop synchronously while waiting for admission
    /// that only that same loop could make room for — with `timeout: None`, an
    /// unrecoverable hang that `kill()` cannot interrupt; with `Some(timeout)`,
    /// a stall for the whole timeout that ends in [`Error::Timeout`] (note that `deadlock-detection` only tracks
    /// `ask` cycles, not `tell`; with that feature enabled, a timeout-less
    /// blocking self-send on a full mailbox panics instead of hanging). The
    /// async [`tell`](Self::tell) waits in the same way; send from a spawned
    /// task that the handler does not await.
    #[cfg_attr(feature = "tracing", tracing::instrument(
        level = "debug",
        name = "actor_blocking_tell",
        fields(
            actor_id = %self.identity(),
            message_type = %std::any::type_name::<M>(),
            timeout_ms = timeout.map(|t| t.as_millis())
        ),
        skip(self, msg)
    ))]
    pub fn blocking_tell<M>(&self, msg: M, timeout: Option<Duration>) -> Result<()>
    where
        M: Send + 'static,
        T: Message<M>,
    {
        let envelope = MailboxMessage::Envelope {
            payload: crate::erase_payload::<T, M>(msg),
            reply_channel: None,           // reply_channel is None for tell
            actor_ref: self.inner.clone(), // Include the actor ref for context
            ask_edge: Default::default(),
        };

        debug!("Sending blocking tell message (fire-and-forget)");

        // Hot path (every context): room in the mailbox — a single lock-free
        // `try_send` completes the call. In particular this skips
        // `block_in_place` on multi-thread-runtime workers, which migrates
        // the whole worker loop to another thread and back (microseconds of
        // scheduler churn) even when the send itself is immediately ready.
        let envelope = match self.inner.mailbox.regular().try_send(envelope) {
            Ok(()) => {
                debug!("Blocking tell message sent successfully");
                return Ok(());
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                crate::dead_letter::record::<M>(
                    self.identity(),
                    crate::dead_letter::DeadLetterReason::ActorStopped,
                    Operation::BlockingTell,
                );
                warn!("Failed to send blocking tell message: mailbox channel closed");
                return Err(Error::Send {
                    identity: self.identity(),
                    details: "Mailbox channel closed",
                });
            }
            Err(mpsc::error::TrySendError::Full(env)) => {
                // A timeout-less blocking self-send on a full mailbox is the
                // same unrecoverable deadlock as the async `tell` case.
                #[cfg(feature = "deadlock-detection")]
                if timeout.is_none() {
                    self.inner.panic_if_self_send_on_full("blocking_tell");
                }
                env
            }
        };

        // Mailbox full: await admission.
        let identity = self.identity();
        match timeout {
            Some(timeout) => {
                let inner = Arc::clone(&self.inner);
                let admit = move |timer: Timer| async move {
                    let mailbox = inner.mailbox.regular();
                    match timer.timeout(timeout, mailbox.send(envelope)).await {
                        Ok(Ok(())) => {
                            debug!("Blocking tell message sent successfully");
                            Ok(())
                        }
                        Ok(Err(_)) => {
                            crate::dead_letter::record::<M>(
                                identity,
                                crate::dead_letter::DeadLetterReason::ActorStopped,
                                Operation::BlockingTell,
                            );
                            warn!("Failed to send blocking tell message: mailbox channel closed");
                            Err(Error::Send {
                                identity,
                                details: "Mailbox channel closed",
                            })
                        }
                        Err(_) => {
                            crate::dead_letter::record::<M>(
                                identity,
                                crate::dead_letter::DeadLetterReason::Timeout,
                                Operation::BlockingTell,
                            );
                            warn!(
                                timeout_ms = timeout.as_millis(),
                                "Blocking tell timed out awaiting mailbox admission"
                            );
                            Err(Error::Timeout {
                                identity,
                                timeout,
                                operation: Operation::BlockingTell,
                            })
                        }
                    }
                };
                // In a multi-thread runtime, wait on this thread; otherwise
                // spawn a dedicated one.
                match current_multi_thread_handle() {
                    Some(_) => block_on_with_deadline(timeout, admit),
                    None => run_blocking_with_runtime(
                        identity,
                        Operation::BlockingTell,
                        std::any::type_name::<M>(),
                        "Timeout thread terminated unexpectedly",
                        admit(Timer::Runtime),
                    ),
                }
            }
            None => {
                if let Some(handle) = current_multi_thread_handle() {
                    return block_on_current_runtime(handle, async {
                        let mailbox = self.inner.mailbox.regular();
                        mailbox.send(envelope).await.map_err(|_| {
                            crate::dead_letter::record::<M>(
                                identity,
                                crate::dead_letter::DeadLetterReason::ActorStopped,
                                Operation::BlockingTell,
                            );
                            warn!("Failed to send blocking tell message: mailbox channel closed");
                            Error::Send {
                                identity,
                                details: "Mailbox channel closed",
                            }
                        })
                    });
                }

                // `blocking_send` carries tokio's own guard: in any async
                // context (a `current_thread` runtime worker, or a thread
                // driving `block_on`) it panics with "Cannot block the current
                // thread from within a runtime" instead of parking — and
                // thereby starving — the runtime that must drive the target
                // actor. Do NOT route around that panic with a dedicated
                // thread: the park would turn the loud failure into a silent,
                // kill-proof deadlock of every actor on the caller's runtime.
                let mailbox = self.inner.mailbox.regular();
                let result = mailbox.blocking_send(envelope).map_err(|_| {
                    crate::dead_letter::record::<M>(
                        identity,
                        crate::dead_letter::DeadLetterReason::ActorStopped,
                        Operation::BlockingTell,
                    );
                    Error::Send {
                        identity,
                        details: "Mailbox channel closed",
                    }
                });

                match &result {
                    Ok(_) => debug!("Blocking tell message sent successfully"),
                    Err(e) => warn!(error = %e, "Failed to send blocking tell message"),
                }

                result
            }
        }
    }

    /// Synchronous version of [`ActorRef::ask`] that blocks until the reply is received.
    ///
    /// This method can be used from any thread that is allowed to block
    /// (non-async contexts, a `spawn_blocking` thread), and from within
    /// `async fn` on a multi-thread Tokio runtime. On a thread driving a
    /// `current_thread` runtime it panics; see [§ Panics](#panics).
    ///
    /// # Execution paths
    ///
    /// - **Any thread in the context of a multi-thread Tokio runtime** (a worker,
    ///   including `async fn`, a `block_on` driver, or a `spawn_blocking` thread):
    ///   awaits the reply on this thread, inside
    ///   [`tokio::task::block_in_place`]. With `timeout: Some(_)` this thread
    ///   also keeps the deadline, which therefore does not depend on the
    ///   caller's runtime.
    /// - **`timeout: Some(_)`, any other context that may block** (no
    ///   runtime, or a `spawn_blocking` thread of a `current_thread`
    ///   runtime): spawns a short-lived dedicated thread with a temporary
    ///   single-thread runtime to await the reply with the timeout. Contexts
    ///   that may *not* block panic instead — see [§ Panics](#panics).
    /// - **`timeout: None`, same blockable contexts**: uses Tokio's
    ///   `blocking_send` and `blocking_recv` directly; blocks indefinitely
    ///   until the reply arrives.
    ///
    /// The dedicated thread, which the other `blocking_*` methods use as well,
    /// records dead letters and logs in the caller's current span. A subscriber
    /// installed with [`with_default`](tracing::subscriber::with_default) does
    /// not receive them.
    ///
    /// # Performance Considerations
    ///
    /// Every path waits for mailbox admission and for the actor's reply; a
    /// multi-thread runtime's worker also pays a few microseconds for
    /// `block_in_place`. Outside a multi-thread runtime, `Some(timeout)`
    /// additionally incurs:
    /// - **Thread creation**: ~50-200μs depending on the platform
    /// - **Tokio runtime creation**: ~1-10μs for a single-threaded runtime
    ///
    /// # Worker-pool caveat
    ///
    /// A call made on a multi-thread runtime's worker holds that thread until it
    /// returns, and the runtime takes a thread from its blocking pool
    /// (`max_blocking_threads`, 512 by default) to replace it. Once the pool is
    /// used up and every worker is held, no thread is left to run any task, the
    /// target actor included: the whole runtime stops until a deadline passes —
    /// with `timeout: None`, forever. Prefer [`ask`](Self::ask) from async code,
    /// or call from a [`spawn_blocking`](tokio::task::spawn_blocking) thread,
    /// which holds no worker.
    ///
    /// # Panics
    ///
    /// These apply even when the mailbox has room — unlike the `tell` family
    /// there is no non-blocking fast path, because the reply must always be
    /// awaited. The async counterpart is [`ask`](Self::ask).
    ///
    /// - With the `deadlock-detection` feature enabled, a self-ask (and any
    ///   `ask` cycle that routes back into the calling actor and is tracked,
    ///   see [`ask`](Self::ask)) panics immediately instead of hanging
    ///   or stalling for `timeout` (see the deadlock warning below).
    #[doc = include_str!("doc/blocking_panics.md")]
    ///
    /// # Deadlock warning
    ///
    /// Never call this (or any `blocking_*` method) from inside the actor's own
    /// message handler — directly on `self`, or transitively via a cycle that
    /// asks back into this actor. The call parks the actor's message loop
    /// synchronously while waiting for a reply that only that same loop could
    /// produce — with `timeout: None`, an unrecoverable hang that `kill()`
    /// cannot interrupt; with `Some(timeout)`, a stall for the whole timeout
    /// that ends in [`Error::Timeout`]. Enable
    /// the `deadlock-detection` feature to turn such a cycle into an immediate
    /// panic instead. The async [`ask`](Self::ask) waits in the same way; use
    /// [`tell`](Self::tell), or send from a spawned task that the handler does
    /// not await.
    #[cfg_attr(feature = "tracing", tracing::instrument(
        level = "debug",
        name = "actor_blocking_ask",
        fields(
            actor_id = %self.identity(),
            message_type = %std::any::type_name::<M>(),
            reply_type = %std::any::type_name::<T::Reply>(),
            timeout_ms = timeout.map(|t| t.as_millis())
        ),
        skip(self, msg)
    ))]
    pub fn blocking_ask<M>(&self, msg: M, timeout: Option<Duration>) -> Result<T::Reply>
    where
        T: Message<M>,
        M: Send + 'static,
        T::Reply: Send + 'static,
    {
        // Fast path: caller is inside a multi-thread runtime. Wait on this
        // thread inside `block_in_place` instead of spawning a new one. Safe to
        // call from async contexts on a multi-thread runtime.
        if let Some(handle) = current_multi_thread_handle() {
            return match timeout {
                Some(t) => block_on_with_deadline(t, |timer| {
                    self.ask_timeout_inner(msg, t, Operation::BlockingAsk, timer)
                }),
                None => {
                    block_on_current_runtime(handle, self.ask_inner(msg, Operation::BlockingAsk))
                }
            };
        }

        match timeout {
            Some(timeout_duration) => self.blocking_ask_with_timeout_impl(msg, timeout_duration),
            None => self.blocking_ask_no_timeout(msg),
        }
    }

    /// Internal implementation of blocking_ask without timeout.
    fn blocking_ask_no_timeout<M>(&self, msg: M) -> Result<T::Reply>
    where
        T: Message<M>,
        M: Send + 'static,
        T::Reply: Send + 'static,
    {
        debug!("Sending blocking ask message and waiting for reply");

        // Deadlock detection: see `ActorRefInner::ask`.
        #[cfg(feature = "deadlock-detection")]
        let _guard = crate::register_ask_edge(self.identity(), Operation::BlockingAsk.as_str());
        #[cfg(feature = "deadlock-detection")]
        let ask_edge = _guard.as_ref().map(|g| g.token());
        #[cfg(not(feature = "deadlock-detection"))]
        let ask_edge = ();

        // `blocking_send`/`blocking_recv` carry tokio's own guard: in any
        // async context (a `current_thread` runtime worker, or a thread
        // driving `block_on`) they panic with "Cannot block the current
        // thread from within a runtime" instead of parking — and thereby
        // starving — the runtime that must drive the target actor. Do NOT
        // route around that panic with a dedicated thread: the park would
        // turn the loud failure into a silent, kill-proof deadlock of every
        // actor on the caller's runtime. The panic fires before the message
        // is admitted, so it has no side effects.
        let (reply_tx, reply_rx) = oneshot::channel();
        let envelope = MailboxMessage::Envelope {
            payload: crate::erase_payload::<T, M>(msg),
            reply_channel: Some(reply_tx),
            actor_ref: self.inner.clone(), // Include the actor ref for context
            ask_edge,
        };

        let mailbox = self.inner.mailbox.regular();
        mailbox.blocking_send(envelope).map_err(|_| {
            crate::dead_letter::record::<M>(
                self.identity(),
                crate::dead_letter::DeadLetterReason::ActorStopped,
                Operation::BlockingAsk,
            );

            warn!("Failed to send blocking ask message: mailbox channel closed");

            Error::Send {
                identity: self.identity(),
                details: "Mailbox channel closed",
            }
        })?;

        match reply_rx.blocking_recv() {
            Ok(reply_any) => {
                // Successfully received reply from actor
                match reply_any.downcast::<T::Reply>() {
                    Ok(reply) => {
                        debug!("Blocking ask reply received successfully");
                        Ok(*reply)
                    }
                    Err(_) => Err(self
                        .inner
                        .reply_downcast_failed(std::any::type_name::<T::Reply>())),
                }
            }
            Err(_recv_err) => {
                crate::dead_letter::record::<M>(
                    self.identity(),
                    crate::dead_letter::DeadLetterReason::ReplyDropped,
                    Operation::BlockingAsk,
                );

                warn!("Blocking ask reply channel closed unexpectedly");
                Err(Error::Receive {
                    identity: self.identity(),
                    details: "Reply channel closed unexpectedly",
                })
            }
        }
    }

    /// Internal implementation of blocking_ask with timeout using a separate thread and runtime.
    fn blocking_ask_with_timeout_impl<M>(&self, msg: M, timeout: Duration) -> Result<T::Reply>
    where
        T: Message<M>,
        M: Send + 'static,
        T::Reply: Send + 'static,
    {
        let self_clone = self.clone();
        let identity = self.identity();

        run_blocking_with_runtime(
            identity,
            Operation::BlockingAsk,
            std::any::type_name::<M>(),
            "Timeout thread terminated unexpectedly",
            async move {
                self_clone
                    .ask_timeout_inner(msg, timeout, Operation::BlockingAsk, Timer::Runtime)
                    .await
            },
        )
    }

    /// Sends a message to an actor expecting a JoinHandle reply and awaits its completion.
    ///
    /// This method is specifically designed for the pattern where message handlers spawn
    /// long-running asynchronous tasks using `tokio::spawn` and return the `JoinHandle`.
    /// Instead of manually handling the `JoinHandle`, this method automatically awaits
    /// the spawned task and returns the final result.
    ///
    /// # Common Pattern
    ///
    /// This method supports the following actor pattern:
    ///
    /// ```rust,no_run
    /// use rsactor::{Actor, ActorRef, message_handlers};
    /// use tokio::task::JoinHandle;
    /// use std::time::Duration;
    ///
    /// #[derive(Actor)]
    /// struct WorkerActor;
    ///
    /// struct HeavyTask {
    ///     data: String,
    /// }
    ///
    /// #[message_handlers]
    /// impl WorkerActor {
    ///     #[handler]
    ///     async fn handle_heavy_task(
    ///         &mut self,
    ///         msg: HeavyTask,
    ///         _: &ActorRef<Self>
    ///     ) -> JoinHandle<String> {
    ///         let data = msg.data.clone();
    ///         // Spawn a long-running task to avoid blocking the actor
    ///         tokio::spawn(async move {
    ///             tokio::time::sleep(Duration::from_secs(5)).await;
    ///             format!("Processed: {}", data)
    ///         })
    ///     }
    /// }
    /// ```
    ///
    /// # Usage Examples
    ///
    /// See the `examples/ask_join_demo.rs` file for a complete working example that demonstrates:
    /// - Handlers that return `JoinHandle<T>` from spawned tasks
    /// - Using `ask_join` vs regular `ask` with manual await
    /// - Error handling for panicked and cancelled tasks
    /// - Concurrent task execution patterns
    ///
    /// # Error Handling
    ///
    /// This method can return errors in several scenarios:
    /// - Communication errors (actor not available, channels closed): [`Error::Send`], [`Error::Receive`]
    /// - Task execution errors (task panicked, cancelled): [`Error::Join`]
    /// - Type casting errors: [`Error::Downcast`]
    ///
    /// The [`Error::Join`] variant includes the original [`tokio::task::JoinError`]
    /// which provides detailed information about task failures, such as whether
    /// the task was cancelled or panicked.
    ///
    /// # Deadlock warning (self-ask)
    ///
    /// The message is sent with [`ask`](Self::ask), so calling this on the
    /// actor's **own** `ActorRef` from inside one of its handlers or lifecycle
    /// hooks is the same unrecoverable deadlock, **even when the mailbox is
    /// empty**, and [`kill`](Self::kill) cannot interrupt it. Use
    /// [`tell`](Self::tell), or send from a spawned task that the handler does
    /// not await.
    ///
    /// # Panics
    ///
    /// With the `deadlock-detection` feature enabled, on the same `ask` cycles
    /// as [`ask`](Self::ask). The wait for the spawned task, which starts
    /// once the `JoinHandle` has arrived, is not tracked: if that task sends an
    /// `ask` to an actor whose handler is waiting here, both hang without a
    /// panic.
    ///
    /// # Cancellation safety
    ///
    /// Dropping this future mid-flight (e.g. wrapping it in
    /// [`tokio::time::timeout`]) does **not** abort the task the handler
    /// spawned: the `JoinHandle` is merely dropped, which detaches the task —
    /// it runs to completion in the background and its result is discarded.
    /// If you need the spawned work to stop when the caller gives up, use a
    /// plain [`ask`](Self::ask) to receive the `JoinHandle` and call
    /// [`abort`](tokio::task::JoinHandle::abort) on it yourself.
    ///
    /// # Type Safety
    ///
    /// This method enforces compile-time type safety:
    /// - The message type `M` must be handled by actor `T`
    /// - The handler must return `tokio::task::JoinHandle<R>`
    /// - The final return type `R` is automatically inferred and type-checked
    #[cfg_attr(feature = "tracing", tracing::instrument(
        level = "debug",
        name = "actor_ask_join",
        fields(
            actor_id = %self.identity(),
            message_type = %std::any::type_name::<M>(),
            result_type = %std::any::type_name::<R>()
        ),
        skip(self, msg)
    ))]
    pub async fn ask_join<M, R>(&self, msg: M) -> crate::Result<R>
    where
        T: Message<M, Reply = tokio::task::JoinHandle<R>>,
        M: Send + 'static,
        R: Send + 'static,
    {
        tracing::debug!("Sending ask_join message and waiting for task completion");

        let join_handle = self.ask(msg).await?;

        tracing::debug!("Received JoinHandle, awaiting task completion");

        let result = join_handle.await.map_err(|join_error| crate::Error::Join {
            identity: self.identity(),
            source: std::sync::Arc::new(join_error),
        })?;

        tracing::debug!("Task completed successfully");

        Ok(result)
    }

    // ==================== Metrics API ====================

    /// Returns a snapshot of all metrics for this actor.
    ///
    /// The snapshot includes message count, processing times, priority message
    /// counts, uptime, and last activity timestamp.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// let metrics = actor_ref.metrics();
    /// println!("Processed {} messages", metrics.message_count);
    /// println!("Avg time: {:?}", metrics.avg_processing_time);
    /// ```
    #[cfg(feature = "metrics")]
    pub fn metrics(&self) -> crate::MetricsSnapshot {
        self.inner.metrics.snapshot()
    }

    /// Returns the number of **regular-mailbox** messages processed by this
    /// actor. Priority messages are counted separately by
    /// [`priority_message_count`](Self::priority_message_count); sum the two
    /// for an all-channel total.
    #[cfg(feature = "metrics")]
    #[inline]
    pub fn message_count(&self) -> u64 {
        self.inner.metrics.message_count()
    }

    /// Returns the average processing time of **regular-mailbox** messages; see
    /// [`avg_priority_processing_time`](Self::avg_priority_processing_time) for
    /// priority messages.
    ///
    /// Returns `Duration::ZERO` if no such message has been processed yet.
    #[cfg(feature = "metrics")]
    #[inline]
    pub fn avg_processing_time(&self) -> std::time::Duration {
        self.inner.metrics.avg_processing_time()
    }

    /// Returns the maximum processing time observed for a **regular-mailbox**
    /// message; see
    /// [`max_priority_processing_time`](Self::max_priority_processing_time) for
    /// priority messages.
    #[cfg(feature = "metrics")]
    #[inline]
    pub fn max_processing_time(&self) -> std::time::Duration {
        self.inner.metrics.max_processing_time()
    }

    /// Returns the total number of priority messages processed by this actor.
    ///
    /// Always `0` for actors spawned without
    /// [`SpawnOptions::with_priority`](crate::SpawnOptions::with_priority).
    #[cfg(feature = "metrics")]
    #[inline]
    pub fn priority_message_count(&self) -> u64 {
        self.inner.metrics.priority_message_count()
    }

    /// Returns the average priority message processing time.
    #[cfg(feature = "metrics")]
    #[inline]
    pub fn avg_priority_processing_time(&self) -> std::time::Duration {
        self.inner.metrics.avg_priority_processing_time()
    }

    /// Returns the maximum priority message processing time observed.
    #[cfg(feature = "metrics")]
    #[inline]
    pub fn max_priority_processing_time(&self) -> std::time::Duration {
        self.inner.metrics.max_priority_processing_time()
    }

    /// Returns the total number of idle events processed by
    /// [`Actor::on_idle`](crate::Actor::on_idle) (successful returns only).
    ///
    /// Always `0` for actors spawned without
    /// [`SpawnOptions::with_idle`](crate::SpawnOptions::with_idle).
    #[cfg(feature = "metrics")]
    #[inline]
    pub fn idle_event_count(&self) -> u64 {
        self.inner.metrics.idle_event_count()
    }

    /// Returns the average `on_idle` processing time per event (successful
    /// returns only).
    #[cfg(feature = "metrics")]
    #[inline]
    pub fn avg_idle_processing_time(&self) -> std::time::Duration {
        self.inner.metrics.avg_idle_processing_time()
    }

    /// Returns the maximum `on_idle` processing time observed (successful
    /// returns only).
    #[cfg(feature = "metrics")]
    #[inline]
    pub fn max_idle_processing_time(&self) -> std::time::Duration {
        self.inner.metrics.max_idle_processing_time()
    }

    /// Returns the time elapsed since the actor started.
    #[cfg(feature = "metrics")]
    #[inline]
    pub fn uptime(&self) -> std::time::Duration {
        self.inner.metrics.uptime()
    }

    /// Returns the timestamp of the last completed unit of work — a message
    /// (regular or priority) or an idle event.
    ///
    /// Returns `None` if no work has completed yet.
    #[cfg(feature = "metrics")]
    #[inline]
    pub fn last_activity(&self) -> Option<std::time::SystemTime> {
        self.inner.metrics.last_activity()
    }
}

impl<T: Actor> Clone for ActorRef<T> {
    #[inline]
    fn clone(&self) -> Self {
        ActorRef::from_inner(Arc::clone(&self.inner))
    }
}

/// Error returned by [`ActorRef::subscribe_idle`], handing the rejected
/// stream back to the caller.
///
/// Idle streams frequently wrap exclusive, non-reconstructible resources —
/// the only receiver of a data channel, a file/OS event watcher, a network
/// subscription. Returning ownership on failure means a retryable rejection
/// ([`Error::ChannelFull`]) can actually be retried *with the same stream*,
/// and a terminal one ([`Error::Send`], [`Error::IdleChannelNotEnabled`])
/// still lets the caller route the events elsewhere instead of losing the
/// source.
///
/// Converts into [`Error`] (dropping the stream) via `From`, so
/// `subscribe_idle(...)?` keeps working in functions returning
/// [`Result`](crate::Result) or `anyhow::Result`.
pub struct IdleSubscribeError<T: Actor> {
    /// Why the subscription was rejected.
    pub error: Error,
    /// The stream that was not installed, recoverable via
    /// [`take_stream`](Self::take_stream) / [`into_parts`](Self::into_parts).
    /// Behind a `Mutex` purely so this error is `Sync` (a `BoxStream` is only
    /// `Send`), which `?`-conversion into types like `anyhow::Error` requires.
    stream: std::sync::Mutex<Option<BoxStream<'static, T::IdleEvent>>>,
}

impl<T: Actor> IdleSubscribeError<T> {
    fn new(error: Error, stream: BoxStream<'static, T::IdleEvent>) -> Self {
        Self {
            error,
            stream: std::sync::Mutex::new(Some(stream)),
        }
    }

    /// Takes back ownership of the rejected stream for reuse (e.g. a retry,
    /// or routing the events elsewhere). Returns `None` only if it was
    /// already taken.
    pub fn take_stream(&self) -> Option<BoxStream<'static, T::IdleEvent>> {
        self.stream
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    /// Splits this into the underlying [`Error`] and the rejected stream
    /// (`None` only if [`take_stream`](Self::take_stream) was called first).
    pub fn into_parts(self) -> (Error, Option<BoxStream<'static, T::IdleEvent>>) {
        let stream = self
            .stream
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (self.error, stream)
    }
}

impl<T: Actor> fmt::Debug for IdleSubscribeError<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let taken = self
            .stream
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_none();
        f.debug_struct("IdleSubscribeError")
            .field("error", &self.error)
            .field(
                "stream",
                &format_args!(
                    "{}BoxStream<{}>",
                    if taken { "taken " } else { "" },
                    std::any::type_name::<T::IdleEvent>()
                ),
            )
            .finish()
    }
}

impl<T: Actor> fmt::Display for IdleSubscribeError<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.error.fmt(f)
    }
}

impl<T: Actor> std::error::Error for IdleSubscribeError<T> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        // `Display` already delegates to `self.error`, so returning
        // `&self.error` here would print the same message twice in chain
        // reports (anyhow's "Caused by:"). Skip straight to the inner
        // error's own source; `self.error` stays reachable via the public
        // field.
        std::error::Error::source(&self.error)
    }
}

impl<T: Actor> From<IdleSubscribeError<T>> for Error {
    fn from(e: IdleSubscribeError<T>) -> Self {
        e.error
    }
}

/// A weak, type-safe reference to an actor of type `T`.
///
/// `ActorWeak<T>` is a weak reference: it does not count toward the strong references
/// that keep an actor running, so the actor stops once the last [`ActorRef<T>`] is
/// dropped even while `ActorWeak`s remain. It can be upgraded to a strong
/// [`ActorRef<T>`] while a strong reference exists and the actor's runtime loop has not
/// exited; see [`upgrade`](ActorWeak::upgrade) for what the result does not guarantee.
/// Like [`ActorRef<T>`], it maintains compile-time type safety for the actor type `T`.
///
/// ## Creating `ActorWeak<T>`
///
/// `ActorWeak<T>` instances are created by calling [`downgrade`](ActorRef::downgrade) on an
/// existing [`ActorRef<T>`]:
///
/// ```ignore
/// let weak_ref = ActorRef::downgrade(&actor_ref);
/// ```
///
/// ## Upgrading to `ActorRef<T>`
///
/// An `ActorWeak<T>` can be upgraded to an `ActorRef<T>` using the [`upgrade`](ActorWeak::upgrade) method:
///
/// ```ignore
/// if let Some(strong_ref) = weak_ref.upgrade() {
///     // A strong reference existed and the runtime loop had not exited. This does
///     // not guarantee the message is processed (see `upgrade`).
///     strong_ref.tell(MyMessage).await?;
/// } else {
///     // No strong reference is left, or the runtime loop has exited;
///     // `on_stop` may still be running.
/// }
/// ```
pub struct ActorWeak<T: Actor> {
    /// The unique identifier for this actor instance
    id: Identity,
    /// Weak reference to the sender set that every strong [`ActorRef`] of
    /// this actor shares. It upgrades while at least one of them exists
    /// (mailbox envelopes not yet processed count as well, since each holds
    /// the same `Arc`).
    inner: Weak<ActorRefInner>,
    /// Strong reference to metrics (survives actor drop for post-mortem analysis)
    #[cfg(feature = "metrics")]
    metrics: Arc<MetricsCollector>,
    /// See the field of the same name on [`ActorRef`].
    _actor: PhantomData<fn(T) -> T>,
}

// Manual `Debug` for the same reason as [`ActorRef`]: avoid the derive's
// spurious `T: Debug` bound on an actor type that need not be `Debug`.
impl<T: Actor> fmt::Debug for ActorWeak<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut s = f.debug_struct("ActorWeak");
        s.field("id", &self.id).field("inner", &self.inner);
        #[cfg(feature = "metrics")]
        s.field("metrics", &self.metrics);
        s.finish()
    }
}

impl<T: Actor> ActorWeak<T> {
    /// Attempts to upgrade the weak reference to a strong, type-safe reference.
    ///
    /// Returns `Some(ActorRef<T>)` while at least one strong [`ActorRef`] exists and the
    /// actor's runtime loop has not yet closed its channel receivers, `None` otherwise.
    /// `None` does not mean the actor value has been dropped: once the last strong
    /// reference is gone, `on_stop` can still be running. `Some` does not mean a message
    /// will be processed: after `stop()`/`kill()` is observed, a `tell` through the returned
    /// reference can still return `Ok` and then be discarded at shutdown.
    ///
    /// The runtime holds strong references of its own: one until `on_start` returns, and
    /// one in every message or stop signal that is queued or being handled. `upgrade()` can
    /// therefore still return `Some` after the caller's last [`ActorRef`] is dropped.
    ///
    /// Every strong [`ActorRef`] of an actor shares one set of channel senders (mailbox,
    /// terminate, and the priority and idle-subscribe senders when enabled at spawn), so
    /// the senders exist together and are released together when the last strong reference
    /// is dropped. The upgraded [`ActorRef`] is another reference to that same set: its
    /// [`has_priority_channel()`](ActorRef::has_priority_channel) and
    /// [`has_idle_channel()`](ActorRef::has_idle_channel) report what was requested at spawn.
    #[inline]
    pub fn upgrade(&self) -> Option<ActorRef<T>> {
        // Fails once no strong `ActorRef` (and no unprocessed envelope) holds
        // the shared sender set.
        let inner = self.inner.upgrade()?;
        // Strong refs lingering after the runtime loop exited keep the
        // refcount positive, but the closed receivers reveal the actor is
        // gone for good.
        inner.is_alive().then(|| ActorRef::from_inner(inner))
    }

    /// Returns the unique ID of the actor this weak reference points to.
    pub fn identity(&self) -> Identity {
        self.id
    }

    /// Checks if the actor might still be alive.
    ///
    /// Performs the same check as [`upgrade`](ActorWeak::upgrade). Returns
    /// `false` once every strong reference has been dropped (including the ones
    /// the runtime holds, see `upgrade`), or once the actor's runtime loop has
    /// exited and closed its channels (graceful stop, kill, or a lifecycle
    /// failure) — the latter catches fully stopped actors whose strong
    /// [`ActorRef`] clones still linger in registries, matching
    /// [`ActorRef::is_alive`]. As with `upgrade`, `false` does not mean the
    /// actor value has been dropped (`on_stop` can still be running), and
    /// `true` does not mean a message will be processed (after
    /// `stop()`/`kill()` is observed, a `tell` can still return `Ok` and then be
    /// discarded at shutdown).
    ///
    /// **Note**: This is a heuristic check — the actor can stop between this
    /// call and the next operation. To act on the actor, use
    /// [`upgrade`](ActorWeak::upgrade): the returned [`ActorRef`] keeps the actor
    /// from terminating by ref-drop, but not from `stop()`, `kill()`, or a
    /// lifecycle failure. To confirm processing, use `ask` and check the reply.
    #[inline]
    pub fn is_alive(&self) -> bool {
        self.inner.upgrade().is_some_and(|inner| inner.is_alive())
    }

    /// Returns a snapshot of all metrics for this actor.
    ///
    /// `ActorWeak` holds the metrics by strong reference precisely so they
    /// survive the actor: this accessor keeps working after the actor has
    /// fully stopped (when [`upgrade`](Self::upgrade) already returns `None`),
    /// enabling post-mortem analysis from a retained weak handle.
    #[cfg(feature = "metrics")]
    pub fn metrics(&self) -> crate::MetricsSnapshot {
        self.metrics.snapshot()
    }
}

impl<T: Actor> Clone for ActorWeak<T> {
    #[inline]
    fn clone(&self) -> Self {
        ActorWeak {
            id: self.id,
            inner: Weak::clone(&self.inner),
            #[cfg(feature = "metrics")]
            metrics: self.metrics.clone(),
            _actor: PhantomData,
        }
    }
}

/// `ActorRef<T>` and `ActorWeak<T>` are invariant in `T` (see the `_actor`
/// field of [`ActorRef`]). Doctests only: each block compiles if the marker of
/// the type it names becomes covariant, and is otherwise rejected with E0308.
///
/// ```compile_fail,E0308
/// use rsactor::{Actor, ActorRef};
/// #[derive(Actor)]
/// struct H<F: Send + 'static>(F);
/// fn coerce(r: ActorRef<H<for<'a> fn(&'a str)>>) -> ActorRef<H<fn(&'static str)>> { r }
/// # fn main() {}
/// ```
///
/// ```compile_fail,E0308
/// use rsactor::{Actor, ActorWeak};
/// #[derive(Actor)]
/// struct H<F: Send + 'static>(F);
/// fn coerce(w: ActorWeak<H<for<'a> fn(&'a str)>>) -> ActorWeak<H<fn(&'static str)>> { w }
/// # fn main() {}
/// ```
#[cfg(doctest)]
struct ReferenceVarianceDoctests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dead_letter::dead_letter_count;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// `Send`, but neither `Sync` nor `RefUnwindSafe`.
    struct NotSync(#[allow(dead_code)] std::cell::Cell<u8>);

    impl Actor for NotSync {
        type Args = ();
        type Error = std::convert::Infallible;
        type IdleEvent = ();

        async fn on_start(_: (), _: &ActorRef<Self>) -> std::result::Result<Self, Self::Error> {
            Ok(NotSync(std::cell::Cell::new(0)))
        }
    }

    impl Message<()> for NotSync {
        type Reply = ();

        async fn handle(&mut self, _: (), _: &ActorRef<Self>) {}
    }

    // The reference types name the actor type only in a `PhantomData`. These
    // are the auto traits they had while the channel senders were their own
    // fields; an actor type that lacks some of them must not take them away.
    // `ActorRef` being one pointer is what keeps a clone to a single
    // reference-count increment.
    #[test]
    fn references_keep_auto_traits_and_actor_ref_is_one_pointer() {
        fn assert_auto_traits<
            R: Send + Sync + Unpin + std::panic::UnwindSafe + std::panic::RefUnwindSafe,
        >() {
        }
        assert_auto_traits::<ActorRef<NotSync>>();
        assert_auto_traits::<ActorWeak<NotSync>>();
        assert_eq!(
            std::mem::size_of::<ActorRef<NotSync>>(),
            std::mem::size_of::<usize>()
        );
    }

    // When an `ask_priority` times out, or finds the channel closed while it waits
    // for the slot, the actor may be asking the caller already. So the wait-for edge
    // must be gone before the dead letter is recorded, because the subscriber can
    // take long.
    #[cfg(feature = "deadlock-detection")]
    #[test]
    fn failed_ask_priority_records_its_dead_letter_without_an_edge() {
        use futures::FutureExt;
        use tracing_subscriber::layer::{Context, Layer, SubscriberExt};

        /// On every event, lets `callee` ask `caller`.
        struct AskBack {
            caller: Identity,
            callee: Identity,
            asked: Arc<AtomicBool>,
        }

        impl<S: tracing::Subscriber> Layer<S> for AskBack {
            fn on_event(&self, _: &tracing::Event<'_>, _: Context<'_, S>) {
                crate::CURRENT_ACTOR.sync_scope(self.callee, || {
                    drop(crate::register_ask_edge(self.caller, "ask"));
                });
                self.asked.store(true, Ordering::SeqCst);
            }
        }

        let _counter = crate::dead_letter::lock_counter_for_test();
        let runtime = build_temporary_runtime().unwrap();
        let _context = runtime.enter();
        // Ids that no other test in this process uses: the graph is global.
        let caller = Identity::new(u64::MAX, "Caller");
        let callee = Identity::new(u64::MAX - 1, "Callee");
        let (mailbox, mut receivers) = crate::mailbox::channels(1, Some(1), None);
        let (terminate_tx, _terminate_rx) = mpsc::channel(1);
        let actor_ref = ActorRef::<NotSync>::new(
            callee,
            mailbox,
            terminate_tx,
            #[cfg(feature = "metrics")]
            Arc::new(MetricsCollector::new()),
        );

        let asked = Arc::new(AtomicBool::new(false));
        let subscriber = tracing_subscriber::registry().with(AskBack {
            caller,
            callee,
            asked: asked.clone(),
        });
        let _subscriber = tracing::subscriber::set_default(subscriber);

        // The first one times out waiting for the reply; its message stays in the
        // slot, so the second one times out waiting for that.
        for _ in 0..2 {
            let now = Timer::CallingThread(Some(Instant::now()));
            let ask = actor_ref.ask_priority_inner((), Duration::ZERO, Operation::AskPriority, now);
            let result = crate::CURRENT_ACTOR.scope(caller, ask).now_or_never();
            assert!(
                matches!(result, Some(Err(Error::Timeout { .. }))),
                "{result:?}"
            );
            assert!(
                asked.swap(false, Ordering::SeqCst),
                "no dead letter was recorded"
            );
        }

        let limit = Duration::from_secs(10);
        let ask = crate::CURRENT_ACTOR.scope(caller, actor_ref.ask_priority((), limit));
        let mut ask = std::pin::pin!(ask);
        assert!(ask.as_mut().now_or_never().is_none(), "the slot is taken");
        receivers.priority.as_mut().unwrap().close();
        let result = ask.now_or_never();
        assert!(
            matches!(result, Some(Err(Error::Send { .. }))),
            "{result:?}"
        );
        assert!(asked.load(Ordering::SeqCst), "no dead letter was recorded");
    }

    /// When dropped, lets `callee` ask `caller`.
    #[cfg(feature = "deadlock-detection")]
    struct AskBackOnDrop {
        caller: Identity,
        callee: Identity,
        asked: Arc<AtomicBool>,
    }

    #[cfg(feature = "deadlock-detection")]
    impl Drop for AskBackOnDrop {
        fn drop(&mut self) {
            crate::CURRENT_ACTOR.sync_scope(self.callee, || {
                drop(crate::register_ask_edge(self.caller, "ask"));
            });
            self.asked.store(true, Ordering::SeqCst);
        }
    }

    #[cfg(feature = "deadlock-detection")]
    impl Message<AskBackOnDrop> for NotSync {
        type Reply = ();

        async fn handle(&mut self, _: AskBackOnDrop, _: &ActorRef<Self>) {}
    }

    // An `ask` that ends while it waits for room in the queue drops its message
    // itself. The `Drop` can take long as well, so the edge must be gone by then.
    #[cfg(feature = "deadlock-detection")]
    #[test]
    fn unsent_ask_drops_its_message_without_an_edge() {
        use futures::FutureExt;

        let _counter = crate::dead_letter::lock_counter_for_test();
        // Ids that no other test in this process uses: the graph is global.
        let caller = Identity::new(u64::MAX - 2, "Caller");
        let callee = Identity::new(u64::MAX - 3, "Callee");
        let (mailbox, _receivers) = crate::mailbox::channels(1, Some(1), None);
        let (terminate_tx, _terminate_rx) = mpsc::channel(1);
        let actor_ref = ActorRef::<NotSync>::new(
            callee,
            mailbox,
            terminate_tx,
            #[cfg(feature = "metrics")]
            Arc::new(MetricsCollector::new()),
        );
        let limit = Duration::ZERO;
        actor_ref.blocking_tell((), None).unwrap();
        actor_ref.blocking_tell_priority((), limit).unwrap();

        let asked = Arc::new(AtomicBool::new(false));
        let msg = || AskBackOnDrop {
            caller,
            callee,
            asked: asked.clone(),
        };
        let now = Timer::CallingThread(Some(Instant::now()));
        let ask = actor_ref.ask_timeout_inner(msg(), limit, Operation::Ask, now);
        let ask_priority = actor_ref.ask_priority_inner(msg(), limit, Operation::AskPriority, now);
        // The last one does not end by itself; `now_or_never` drops it.
        for (ask, times_out) in [
            (ask.boxed(), true),
            (ask_priority.boxed(), true),
            (actor_ref.ask(msg()).boxed(), false),
        ] {
            let result = crate::CURRENT_ACTOR.scope(caller, ask).now_or_never();
            match result {
                Some(Err(Error::Timeout { .. })) if times_out => {}
                None if !times_out => {}
                other => panic!("times out: {times_out}, got {other:?}"),
            }
            assert!(
                asked.swap(false, Ordering::SeqCst),
                "the message was not dropped"
            );
        }
    }

    #[test]
    fn blocking_slow_path_records_unstarted_message_as_dead_letter() {
        let _counter = crate::dead_letter::lock_counter_for_test();
        let identity = Identity::new(1, "TestActor");
        let message_fut = |polled: Arc<AtomicBool>| async move {
            polled.store(true, Ordering::SeqCst);
            Ok(())
        };
        let real_build = || {
            tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
        };
        let real_spawn = |body: Box<dyn FnOnce() -> Result<()> + Send + 'static>| {
            std::thread::Builder::new().spawn(body)
        };

        // Thread spawn fails: the message is never polled and is recorded.
        let polled = Arc::new(AtomicBool::new(false));
        let before = dead_letter_count();
        let err = run_blocking_on(
            identity,
            Operation::BlockingAsk,
            "TestMsg",
            "unused",
            message_fut(polled.clone()),
            |_body| Err(std::io::Error::from(std::io::ErrorKind::WouldBlock)),
            real_build,
        )
        .unwrap_err();
        assert!(matches!(err, Error::Runtime { .. }), "{err:?}");
        assert!(!polled.load(Ordering::SeqCst));
        assert_eq!(dead_letter_count() - before, 1);

        // Runtime build fails on the spawned thread: same outcome.
        let polled = Arc::new(AtomicBool::new(false));
        let before = dead_letter_count();
        let err = run_blocking_on(
            identity,
            Operation::BlockingTell,
            "TestMsg",
            "unused",
            message_fut(polled.clone()),
            real_spawn,
            || Err(std::io::Error::other("injected build failure")),
        )
        .unwrap_err();
        assert!(matches!(err, Error::Runtime { .. }), "{err:?}");
        assert!(!polled.load(Ordering::SeqCst));
        assert_eq!(dead_letter_count() - before, 1);

        // Both steps succeed: the future runs and nothing is recorded.
        let polled = Arc::new(AtomicBool::new(false));
        let before = dead_letter_count();
        run_blocking_on(
            identity,
            Operation::BlockingTell,
            "TestMsg",
            "unused",
            message_fut(polled.clone()),
            real_spawn,
            real_build,
        )
        .unwrap();
        assert!(polled.load(Ordering::SeqCst));
        assert_eq!(dead_letter_count() - before, 0);
    }

    // A panic on the blocking thread becomes `Error::Runtime`, with the panic
    // text appended when the payload is a `&str` or a `String`. Records no
    // dead letter: the message was already polled when it panicked.
    #[test]
    fn blocking_slow_path_reports_panic_text_as_runtime_error() {
        // `resume_unwind` keeps the payload's type exactly and skips the panic
        // hook, so the test prints nothing.
        async fn panic_with(payload: Box<dyn std::any::Any + Send>) -> Result<()> {
            std::panic::resume_unwind(payload)
        }

        let identity = Identity::new(1, "TestActor");
        let cases: [(Box<dyn std::any::Any + Send>, &str); 3] = [
            (Box::new("static text"), "worker died: static text"),
            (
                Box::new(String::from("owned text")),
                "worker died: owned text",
            ),
            (Box::new(42_u32), "worker died"),
        ];
        for (payload, expected) in cases {
            let err = run_blocking_on(
                identity,
                Operation::BlockingAsk,
                "TestMsg",
                "worker died",
                panic_with(payload),
                |body: Box<dyn FnOnce() -> Result<()> + Send + 'static>| {
                    std::thread::Builder::new().spawn(body)
                },
                || {
                    tokio::runtime::Builder::new_current_thread()
                        .enable_time()
                        .build()
                },
            )
            .unwrap_err();
            match err {
                Error::Runtime {
                    details, source, ..
                } => {
                    assert_eq!(details, expected);
                    assert!(source.is_none());
                }
                other => panic!("expected Error::Runtime, got {other:?}"),
            }
        }
    }
}
