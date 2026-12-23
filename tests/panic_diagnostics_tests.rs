// Copyright 2022 Jeff Kim <hiking90@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! What an application can observe when an actor task ends by a panic.
//!
//! The runtime does not catch panics: the `JoinHandle` resolves to
//! `Err(JoinError)`. These tests pin down what happens around that unwind —
//! the `error!` record that names the actor, the dead-letter drain, the
//! actor's own `Drop` — and compile the supervision pattern documented in
//! `docs/FAQ.md` (Q17).
//!
//! Two pieces of process state are shared, so the setup is deliberate:
//!
//! - **tracing events** are captured with `tracing::subscriber::set_default`,
//!   which is thread-local. `#[tokio::test]` uses a current-thread runtime, so
//!   every actor task spawned by a test runs on that test's thread and reports
//!   to that test's subscriber only.
//! - **the dead-letter counter** is process-global. An `ask` to a panicking
//!   handler records a caller-side dead letter too, so *every* test here takes
//!   `serial_lock` for its whole body, not only the counter-reading ones.

use rsactor::{dead_letter_count, spawn, Actor, ActorRef, ActorWeak, Message};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::Notify;
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};

/// Substring of the runtime's panic record; see `LifecycleChannels::drop`.
const PANIC_RECORD: &str = "panic unwind";

fn serial_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

// ---------------------------------------------------------------------------
// Event capture
// ---------------------------------------------------------------------------

type Records = Arc<Mutex<Vec<(Level, String)>>>;

/// Stores `(level, message)` for every event. With `panic_on` set, it panics
/// on an event whose message contains that text — standing in for a
/// misbehaving subscriber.
struct CaptureLayer {
    records: Records,
    panic_on: Option<&'static str>,
}

struct MessageVisitor(String);

impl Visit for MessageVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.0 = format!("{value:?}");
        }
    }
}

impl<S: Subscriber> Layer<S> for CaptureLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let mut visitor = MessageVisitor(String::new());
        event.record(&mut visitor);
        let message = visitor.0;
        let hit = self.panic_on.is_some_and(|text| message.contains(text));
        self.records
            .lock()
            .unwrap()
            .push((*event.metadata().level(), message));
        if hit {
            panic!("capture layer: deliberate panic on the runtime's panic record");
        }
    }
}

fn capture(panic_on: Option<&'static str>) -> (Records, tracing::subscriber::DefaultGuard) {
    let records = Records::default();
    let subscriber = tracing_subscriber::registry().with(CaptureLayer {
        records: records.clone(),
        panic_on,
    });
    let guard = tracing::subscriber::set_default(subscriber);
    (records, guard)
}

/// The runtime's panic records, as `(level, message)`.
fn panic_records(records: &Records) -> Vec<(Level, String)> {
    records
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, message)| message.contains(PANIC_RECORD))
        .cloned()
        .collect()
}

/// Asserts exactly one ERROR panic record, naming `identity`.
fn assert_one_record_naming(records: &Records, identity: &str) {
    let found = panic_records(records);
    assert_eq!(found.len(), 1, "expected one panic record, got {found:?}");
    let (level, message) = &found[0];
    assert_eq!(*level, Level::ERROR, "panic record level: {message}");
    assert!(
        message.contains(identity),
        "panic record must name the actor {identity}: {message}"
    );
}

// ---------------------------------------------------------------------------
// Actors
// ---------------------------------------------------------------------------

/// Where a `Fragile` actor panics.
#[derive(Debug, Clone, Copy, PartialEq)]
enum PanicAt {
    Handler,
    OnStart,
    OnStop,
}

/// Panics at the configured point. `Wedge` parks the handler until `proceed`
/// is notified and then panics, so messages can be queued behind it. `Drop`
/// sets `dropped`.
#[derive(Debug)]
struct Fragile {
    at: PanicAt,
    dropped: Arc<AtomicBool>,
}

struct FragileArgs {
    at: PanicAt,
    dropped: Arc<AtomicBool>,
}

impl Actor for Fragile {
    type Args = FragileArgs;
    type Error = anyhow::Error;
    type IdleEvent = ();

    async fn on_start(args: Self::Args, _: &ActorRef<Self>) -> Result<Self, Self::Error> {
        if args.at == PanicAt::OnStart {
            panic!("fragile: on_start");
        }
        Ok(Fragile {
            at: args.at,
            dropped: args.dropped,
        })
    }

    async fn on_stop(&mut self, _: &ActorWeak<Self>, _: bool) -> Result<(), Self::Error> {
        if self.at == PanicAt::OnStop {
            panic!("fragile: on_stop");
        }
        Ok(())
    }
}

impl Drop for Fragile {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

struct Boom;

impl Message<Boom> for Fragile {
    type Reply = ();

    async fn handle(&mut self, _: Boom, _: &ActorRef<Self>) {
        panic!("fragile: handler");
    }
}

struct Wedge {
    entered: Arc<Notify>,
    proceed: Arc<Notify>,
}

impl Message<Wedge> for Fragile {
    type Reply = ();

    async fn handle(&mut self, msg: Wedge, _: &ActorRef<Self>) {
        msg.entered.notify_one();
        msg.proceed.notified().await;
        panic!("fragile: wedged handler");
    }
}

struct Note;

impl Message<Note> for Fragile {
    type Reply = ();

    async fn handle(&mut self, _: Note, _: &ActorRef<Self>) {}
}

fn spawn_fragile(
    at: PanicAt,
) -> (
    ActorRef<Fragile>,
    tokio::task::JoinHandle<rsactor::ActorResult<Fragile>>,
    Arc<AtomicBool>,
) {
    let dropped = Arc::new(AtomicBool::new(false));
    let (actor_ref, handle) = spawn::<Fragile>(FragileArgs {
        at,
        dropped: dropped.clone(),
    });
    (actor_ref, handle, dropped)
}

// ---------------------------------------------------------------------------
// The panic record
// ---------------------------------------------------------------------------

#[tokio::test]
async fn handler_panic_logs_actor_identity() {
    let _serial = serial_lock().lock().await;
    let (records, _guard) = capture(None);

    let (actor_ref, handle, _) = spawn_fragile(PanicAt::Handler);
    let identity = actor_ref.identity().to_string();
    actor_ref.tell(Boom).await.unwrap();

    let err = handle.await.expect_err("a handler panic must end the task");
    assert!(err.is_panic());
    assert_one_record_naming(&records, &identity);
}

#[tokio::test]
async fn on_start_panic_logs_actor_identity() {
    let _serial = serial_lock().lock().await;
    let (records, _guard) = capture(None);

    let (actor_ref, handle, _) = spawn_fragile(PanicAt::OnStart);
    let identity = actor_ref.identity().to_string();

    let err = handle
        .await
        .expect_err("an on_start panic must end the task");
    assert!(err.is_panic());
    assert_one_record_naming(&records, &identity);
}

#[tokio::test]
async fn on_stop_panic_logs_actor_identity() {
    let _serial = serial_lock().lock().await;
    let (records, _guard) = capture(None);

    let (actor_ref, handle, _) = spawn_fragile(PanicAt::OnStop);
    let identity = actor_ref.identity().to_string();
    actor_ref.stop().await;

    let err = handle
        .await
        .expect_err("an on_stop panic must end the task");
    assert!(err.is_panic());
    assert_one_record_naming(&records, &identity);
}

/// Cancellation drops the task future without unwinding, so it is not
/// reported as a panic.
#[tokio::test]
async fn abort_does_not_log_panic_record() {
    let _serial = serial_lock().lock().await;
    let (records, _guard) = capture(None);

    let (_actor_ref, handle, _) = spawn_fragile(PanicAt::Handler);
    // Let on_start run so the abort hits the main loop, not the spawn.
    tokio::task::yield_now().await;
    handle.abort();

    let err = handle.await.expect_err("an aborted task must not complete");
    assert!(err.is_cancelled());
    assert!(
        panic_records(&records).is_empty(),
        "abort must not produce a panic record: {:?}",
        records.lock().unwrap()
    );
}

/// `spawn` outside a runtime panics before any actor task exists, so there is
/// no task to report. This checks only the observable outcome and is not a
/// regression test for the runtime check in `spawn_with_options`: the record
/// it looks for appears only on tokio 1.22 (the declared minimum), which
/// panics in `spawn` while still holding the task future. Newer tokio,
/// including the lockfile's version that CI runs, drops the future before
/// panicking, so this passes with or without that check. The unit test
/// `actor::tests::spawn_outside_runtime_panics_before_building_the_guard`
/// checks the ordering itself on any tokio.
#[test]
fn spawn_outside_runtime_does_not_log_panic_record() {
    let _serial = serial_lock().blocking_lock();
    let (records, _guard) = capture(None);

    let spawned = std::panic::catch_unwind(|| spawn_fragile(PanicAt::Handler));

    assert!(spawned.is_err(), "spawn outside a Tokio runtime must panic");
    assert!(
        panic_records(&records).is_empty(),
        "a spawn that never created a task must not produce a panic record: {:?}",
        records.lock().unwrap()
    );
}

// ---------------------------------------------------------------------------
// Around the unwind
// ---------------------------------------------------------------------------

const QUEUED: u64 = 5;

/// Parks the actor in `Wedge`, queues `QUEUED` tells behind it, releases the
/// handler so it panics, and returns how many dead letters that recorded.
async fn queued_tells_discarded_by_panic() -> u64 {
    let (actor_ref, handle, _) = spawn_fragile(PanicAt::Handler);
    let entered = Arc::new(Notify::new());
    let proceed = Arc::new(Notify::new());

    actor_ref
        .tell(Wedge {
            entered: entered.clone(),
            proceed: proceed.clone(),
        })
        .await
        .unwrap();
    entered.notified().await;
    for _ in 0..QUEUED {
        actor_ref.tell(Note).await.unwrap(); // accepted: the sender sees Ok
    }

    let before = dead_letter_count();
    proceed.notify_one();
    let err = handle.await.expect_err("the wedged handler panics");
    assert!(err.is_panic());
    dead_letter_count() - before
}

#[tokio::test]
async fn panic_drains_mailbox_to_dead_letters() {
    let _serial = serial_lock().lock().await;
    let (_records, _guard) = capture(None);

    assert_eq!(
        queued_tells_discarded_by_panic().await,
        QUEUED,
        "every tell queued behind the panicking handler is a DiscardedAtShutdown dead letter"
    );
}

/// A subscriber that panics on the runtime's panic record must not skip the
/// drain, and must not escape `LifecycleChannels::drop`.
///
/// A regression here does not fail this test: a second panic escaping a
/// `Drop` during an unwind aborts the process, taking the whole test binary
/// with it.
#[tokio::test]
async fn panicking_subscriber_does_not_skip_drain() {
    let _serial = serial_lock().lock().await;
    let (records, _guard) = capture(Some(PANIC_RECORD));

    assert_eq!(
        queued_tells_discarded_by_panic().await,
        QUEUED,
        "the drain must still run after the subscriber panicked on the panic record"
    );
    assert_eq!(
        panic_records(&records).len(),
        1,
        "the capture layer must have seen, and panicked on, the panic record"
    );
}

#[tokio::test]
async fn panic_drops_actor_instance_during_unwind() {
    let _serial = serial_lock().lock().await;

    let (actor_ref, handle, dropped) = spawn_fragile(PanicAt::Handler);
    actor_ref.tell(Boom).await.unwrap();

    assert!(handle.await.expect_err("handler panics").is_panic());
    assert!(
        dropped.load(Ordering::SeqCst),
        "the actor struct must be dropped during the unwind; Drop is the cleanup path"
    );
}

/// How a `Leaver` stops.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Exit {
    Completed,
    OnStartError,
    OnStopErrorAfterKill,
    OnStopErrorAfterStop,
    OnIdleError,
}

/// Sets the flag when it is dropped. The actor owns one; so does the error if
/// `on_start` fails, because there is no actor then.
#[derive(Debug)]
struct DropFlag(Arc<AtomicBool>);

impl Drop for DropFlag {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

impl std::fmt::Display for DropFlag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "configured failure")
    }
}

/// A message, and an idle stream without events, whose `Drop` panics.
/// `resume_unwind` skips the panic hook, so the test prints nothing.
struct PanicOnDrop;

impl Drop for PanicOnDrop {
    fn drop(&mut self) {
        std::panic::resume_unwind(Box::new("in Drop"));
    }
}

impl futures::Stream for PanicOnDrop {
    type Item = ();

    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<()>> {
        std::task::Poll::Pending
    }
}

/// With `queue_message`, leaves a `PanicOnDrop` in its mailbox when it stops.
#[derive(Debug)]
struct Leaver {
    exit: Exit,
    queue_message: bool,
    _flag: DropFlag,
}

impl Actor for Leaver {
    type Args = (Exit, bool, DropFlag);
    type Error = DropFlag;
    type IdleEvent = ();

    async fn on_start(args: Self::Args, actor_ref: &ActorRef<Self>) -> Result<Self, Self::Error> {
        let (exit, queue_message, flag) = args;
        if exit == Exit::OnStartError {
            actor_ref.tell(PanicOnDrop).await.unwrap();
            return Err(flag);
        }
        Ok(Leaver {
            exit,
            queue_message,
            _flag: flag,
        })
    }

    async fn on_idle(&mut self, _: (), _: &ActorWeak<Self>) -> Result<(), Self::Error> {
        Err(DropFlag(Arc::default()))
    }

    async fn on_stop(&mut self, actor: &ActorWeak<Self>, _: bool) -> Result<(), Self::Error> {
        if self.queue_message {
            let actor_ref = actor.upgrade().expect("the test holds a reference");
            actor_ref.tell(PanicOnDrop).await.unwrap();
        }
        match self.exit {
            Exit::OnStopErrorAfterKill | Exit::OnStopErrorAfterStop => {
                Err(DropFlag(Arc::default()))
            }
            _ => Ok(()),
        }
    }
}

impl Message<PanicOnDrop> for Leaver {
    type Reply = ();

    async fn handle(&mut self, _: PanicOnDrop, _: &ActorRef<Self>) {}
}

/// What the actor leaves behind is dropped after its last hook has returned. A
/// panic there must not leak the actor, whose `Drop` is the cleanup path.
#[tokio::test]
async fn panic_while_dropping_leftovers_still_drops_actor_instance() {
    let _serial = serial_lock().lock().await;

    for (exit, queue_message) in [
        (Exit::Completed, true),
        (Exit::Completed, false),
        (Exit::OnStartError, true),
        (Exit::OnStopErrorAfterKill, true),
        (Exit::OnStopErrorAfterKill, false),
        (Exit::OnStopErrorAfterStop, true),
        (Exit::OnStopErrorAfterStop, false),
        (Exit::OnIdleError, true),
        (Exit::OnIdleError, false),
    ] {
        let dropped = Arc::new(AtomicBool::new(false));
        let args = (exit, queue_message, DropFlag(dropped.clone()));
        let opts = rsactor::SpawnOptions::new().with_idle();
        let (actor_ref, handle) = rsactor::spawn_with_options::<Leaver>(args, opts);
        if !queue_message {
            actor_ref.subscribe_idle(PanicOnDrop).unwrap();
        }
        match exit {
            Exit::OnStartError => {}
            Exit::OnIdleError => actor_ref
                .subscribe_idle(futures::stream::iter([()]))
                .unwrap(),
            Exit::OnStopErrorAfterStop => actor_ref.stop().await,
            Exit::Completed | Exit::OnStopErrorAfterKill => {
                // Lets the actor install the stream first; `kill()` comes
                // before subscriptions.
                tokio::task::yield_now().await;
                actor_ref.kill();
            }
        }

        let err = handle.await.expect_err("the panic in Drop ends the task");
        assert!(err.is_panic());
        assert!(
            dropped.load(Ordering::SeqCst),
            "leaked: exit {exit:?}, queue_message {queue_message}"
        );
    }
}

/// A send to a stopped actor gives the message back to the sending call, which
/// records the dead letter before it drops the message.
#[tokio::test]
async fn panic_while_dropping_an_unsent_message_keeps_its_dead_letter() {
    use futures::future::{BoxFuture, FutureExt};
    type Send = fn(&ActorRef<Leaver>) -> BoxFuture<'_, ()>;
    const LIMIT: std::time::Duration = std::time::Duration::from_secs(10);
    let _serial = serial_lock().lock().await;

    let args = (Exit::Completed, false, DropFlag(Arc::default()));
    let opts = rsactor::SpawnOptions::new().with_priority();
    let (actor_ref, handle) = rsactor::spawn_with_options::<Leaver>(args, opts);
    actor_ref.kill();
    handle.await.unwrap();

    let sends: [(&str, Send); 8] = [
        ("tell", |a| a.tell(PanicOnDrop).map(drop).boxed()),
        ("ask", |a| a.ask(PanicOnDrop).map(drop).boxed()),
        ("tell_with_timeout", |a| {
            a.tell_with_timeout(PanicOnDrop, LIMIT).map(drop).boxed()
        }),
        ("ask_with_timeout", |a| {
            a.ask_with_timeout(PanicOnDrop, LIMIT).map(drop).boxed()
        }),
        ("tell_priority", |a| {
            a.tell_priority(PanicOnDrop, LIMIT).map(drop).boxed()
        }),
        ("ask_priority", |a| {
            a.ask_priority(PanicOnDrop, LIMIT).map(drop).boxed()
        }),
        ("blocking_tell", |a| {
            async move { drop(a.blocking_tell(PanicOnDrop, None)) }.boxed()
        }),
        ("blocking_tell_priority", |a| {
            async move { drop(a.blocking_tell_priority(PanicOnDrop, LIMIT)) }.boxed()
        }),
    ];
    for (name, send) in sends {
        let before = dead_letter_count();
        let call = std::panic::AssertUnwindSafe(send(&actor_ref)).catch_unwind();
        assert!(call.await.is_err(), "{name}: the caller gets the panic");
        assert_eq!(dead_letter_count() - before, 1, "{name}");
    }
}

/// How a `Hostile` actor ends.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Ending {
    AbortedBeforeFirstPoll,
    OnStartError,
    Killed,
    AbortedInHandler,
    HandlerPanic,
    StreamPanic,
    OnStopErrorAfterKill,
    OnStopErrorAfterStop,
    OnIdleAndOnStopError,
}

/// Counts its drop, then panics in it. Used for every value of the user's that
/// an actor task drops: the `Args`, the actor, its errors, messages and streams.
#[derive(Debug)]
struct CountedPanic {
    drops: Arc<AtomicUsize>,
    /// As a stream, panics when polled instead of staying pending.
    panic_on_poll: bool,
}

impl CountedPanic {
    fn new(drops: &Arc<AtomicUsize>) -> Self {
        CountedPanic {
            drops: drops.clone(),
            panic_on_poll: false,
        }
    }
}

impl Drop for CountedPanic {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::SeqCst);
        std::panic::resume_unwind(Box::new("in Drop"));
    }
}

impl std::fmt::Display for CountedPanic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "configured failure")
    }
}

impl futures::Stream for CountedPanic {
    type Item = ();

    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<()>> {
        if self.panic_on_poll {
            std::panic::resume_unwind(Box::new("in poll_next"));
        }
        std::task::Poll::Pending
    }
}

#[derive(Debug)]
struct Hostile {
    ending: Ending,
    value: CountedPanic,
}

impl Hostile {
    /// Leaves two messages in the actor's own mailbox.
    async fn queue_two(actor_ref: &ActorRef<Self>, drops: &Arc<AtomicUsize>) {
        for _ in 0..2 {
            actor_ref.tell(CountedPanic::new(drops)).await.unwrap();
        }
    }
}

impl Actor for Hostile {
    type Args = (Ending, CountedPanic);
    type Error = CountedPanic;
    type IdleEvent = ();

    async fn on_start(args: Self::Args, actor_ref: &ActorRef<Self>) -> Result<Self, Self::Error> {
        let (ending, value) = args;
        if ending == Ending::OnStartError {
            Self::queue_two(actor_ref, &value.drops).await;
            return Err(value);
        }
        Ok(Hostile { ending, value })
    }

    async fn on_idle(&mut self, _: (), _: &ActorWeak<Self>) -> Result<(), Self::Error> {
        Err(CountedPanic::new(&self.value.drops))
    }

    async fn on_stop(&mut self, actor: &ActorWeak<Self>, _: bool) -> Result<(), Self::Error> {
        let actor_ref = actor.upgrade().expect("the test holds a reference");
        Self::queue_two(&actor_ref, &self.value.drops).await;
        match self.ending {
            Ending::Killed => Ok(()),
            _ => Err(CountedPanic::new(&self.value.drops)),
        }
    }
}

impl Message<CountedPanic> for Hostile {
    type Reply = ();

    async fn handle(&mut self, _: CountedPanic, _: &ActorRef<Self>) {}
}

impl Message<Boom> for Hostile {
    type Reply = ();

    async fn handle(&mut self, _: Boom, actor_ref: &ActorRef<Self>) {
        Self::queue_two(actor_ref, &self.value.drops).await;
        if self.ending == Ending::HandlerPanic {
            std::panic::resume_unwind(Box::new("in handler"));
        }
        std::future::pending::<()>().await;
    }
}

/// However an actor ends, everything it leaves behind is dropped, and the task
/// ends with `Err(JoinError)`, even if each of those drops panics.
///
/// Most regressions here do not fail this test but abort the test binary: the
/// second panic escapes a `Drop` during the unwind of the first.
#[tokio::test]
async fn every_value_left_behind_is_dropped_when_each_drop_panics() {
    const STREAMS: usize = 3;
    const MESSAGES: usize = 2;
    let _serial = serial_lock().lock().await;

    for (ending, expected) in [
        // The `Args` and the streams, which are still queued.
        (Ending::AbortedBeforeFirstPoll, STREAMS + 1),
        // The error.
        (Ending::OnStartError, STREAMS + MESSAGES + 1),
        // The actor.
        (Ending::Killed, STREAMS + MESSAGES + 1),
        (Ending::AbortedInHandler, STREAMS + MESSAGES + 1),
        (Ending::HandlerPanic, STREAMS + MESSAGES + 1),
        // The actor and a fourth stream.
        (Ending::StreamPanic, STREAMS + 2),
        // The actor and the error.
        (Ending::OnStopErrorAfterKill, STREAMS + MESSAGES + 2),
        (Ending::OnStopErrorAfterStop, STREAMS + MESSAGES + 2),
        // The actor and both errors.
        (Ending::OnIdleAndOnStopError, STREAMS + MESSAGES + 3),
    ] {
        let drops = Arc::new(AtomicUsize::new(0));
        let opts = rsactor::SpawnOptions::new().with_idle();
        let (actor_ref, handle) =
            rsactor::spawn_with_options::<Hostile>((ending, CountedPanic::new(&drops)), opts);
        for _ in 0..STREAMS {
            actor_ref.subscribe_idle(CountedPanic::new(&drops)).unwrap();
        }
        if ending != Ending::AbortedBeforeFirstPoll {
            // Lets the actor install the streams.
            tokio::task::yield_now().await;
        }
        match ending {
            Ending::OnStartError => {}
            Ending::AbortedBeforeFirstPoll => handle.abort(),
            Ending::Killed | Ending::OnStopErrorAfterKill => actor_ref.kill(),
            Ending::OnStopErrorAfterStop => actor_ref.stop().await,
            Ending::HandlerPanic => actor_ref.tell(Boom).await.unwrap(),
            Ending::AbortedInHandler => {
                actor_ref.tell(Boom).await.unwrap();
                tokio::task::yield_now().await;
                handle.abort();
            }
            Ending::StreamPanic => {
                let mut stream = CountedPanic::new(&drops);
                stream.panic_on_poll = true;
                actor_ref.subscribe_idle(stream).unwrap();
            }
            Ending::OnIdleAndOnStopError => actor_ref
                .subscribe_idle(futures::stream::iter([()]))
                .unwrap(),
        }

        let err = handle.await.expect_err("a panic in Drop ends the task");
        assert!(err.is_panic(), "{ending:?}: {err:?}");
        assert_eq!(drops.load(Ordering::SeqCst), expected, "{ending:?}");
    }
}

#[tokio::test]
async fn ask_to_panicking_handler_gets_receive_error() {
    let _serial = serial_lock().lock().await;

    let (actor_ref, handle, _) = spawn_fragile(PanicAt::Handler);
    let reply = actor_ref.ask(Boom).await;

    assert!(
        matches!(reply, Err(rsactor::Error::Receive { .. })),
        "the ask was delivered and its reply sender dropped: {reply:?}"
    );
    assert!(handle.await.expect_err("handler panics").is_panic());
}

// ---------------------------------------------------------------------------
// The documented supervision pattern (docs/FAQ.md, Q17)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn supervisor_reads_panic_payload() {
    let _serial = serial_lock().lock().await;

    let (actor_ref, handle, _) = spawn_fragile(PanicAt::Handler);
    actor_ref.tell(Boom).await.unwrap();

    let observed = match handle.await {
        Ok(_) => panic!("a handler panic is never reported as ActorResult"),
        Err(join_error) if join_error.is_panic() => {
            let payload = join_error.into_panic();
            let text = payload
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| payload.downcast_ref::<String>().map(String::as_str));
            text.map(str::to_owned)
        }
        Err(_cancelled) => panic!("the task was not cancelled"),
    };
    assert_eq!(observed.as_deref(), Some("fragile: handler"));
}
