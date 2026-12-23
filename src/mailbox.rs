// Copyright 2022 Jeff Kim <hiking90@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! The queues into an actor, and how they are emptied when the actor stops.
//!
//! # A push can come after the actor has stopped
//!
//! A tokio `mpsc` send has two steps: acquire a permit, then push. A sender
//! thread preempted between them can push after the actor has closed and
//! drained its queues. If the receivers were gone by then, nothing would free
//! that envelope: it owns an `Arc<ActorRefInner>`, which owns a sender of the
//! very channel the envelope sits in. For an `ask`, the reply channel inside the
//! envelope would stay open too, and the caller would wait forever.
//!
//! So a stopping actor hands its receivers over instead of dropping them.
//! [`shut_down`] closes and drains them, stores them in [`Mailbox::retired`]
//! and drains them once more. Every push, in turn, looks right afterwards
//! whether its queue is closed, and if so drains the retired receivers itself.
//! A drain drops the receiver of a queue that no push can reach any more
//! ([`pop_closed`]), so usually there is nothing to hand over.
//!
//! An envelope pushed with a permit that was outstanding at the first drain
//! cannot escape both:
//!
//! - The sender sees an open queue. The two `SeqCst` fences (one between the
//!   close and the first drain, one between the push and the look) then
//!   guarantee that the first drain sees the envelope.
//! - The sender sees a closed queue and takes the lock before the receivers are
//!   stored. The second drain takes the lock later, so it sees the envelope.
//! - The sender sees a closed queue and takes the lock after they are stored. It
//!   finds the receivers and discards the envelope.
//!
//! The channel senders are private to this module. [`Lane`] is the only way to
//! push, so no send path can leave out the look.

use crate::{ErasedIdleStream, Identity, MailboxMessage, Operation};
use futures::FutureExt;
use std::fmt;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::sync::atomic::{fence, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::{SendError, TrySendError};
use tracing::debug;

/// Creates the queues of one actor. `priority` and `idle_subscribe` give the
/// capacity of the optional queues, `None` leaves them out.
pub(crate) fn channels(
    regular: usize,
    priority: Option<usize>,
    idle_subscribe: Option<usize>,
) -> (Mailbox, MailboxReceivers) {
    let (regular_tx, regular_rx) = mpsc::channel(regular);
    let (priority_tx, priority_rx) = priority.map(mpsc::channel).unzip();
    let (idle_subscribe_tx, idle_subscribe_rx) = idle_subscribe.map(mpsc::channel).unzip();
    (
        Mailbox {
            regular: regular_tx,
            priority: priority_tx,
            idle_subscribe: idle_subscribe_tx,
            retired: Mutex::new(None),
        },
        MailboxReceivers {
            regular: Some(regular_rx),
            priority: priority_rx,
            idle_subscribe: idle_subscribe_rx,
        },
    )
}

/// The sending side of an actor's queues, shared by all of its references.
pub(crate) struct Mailbox {
    regular: mpsc::Sender<MailboxMessage>,
    /// `None` when the actor was spawned without `SpawnOptions::with_priority()`.
    priority: Option<mpsc::Sender<MailboxMessage>>,
    /// Registers new idle-event streams with the actor's runtime, which merges
    /// them into one to drive [`Actor::on_idle`](crate::Actor::on_idle).
    /// `None` when the actor was spawned without `SpawnOptions::with_idle()`.
    idle_subscribe: Option<mpsc::Sender<ErasedIdleStream>>,
    /// The receivers of an actor that has stopped; `None` while it runs. Locked
    /// only by [`shut_down`] and by a sender that finds its queue closed right
    /// after a push, so never before the actor begins to stop.
    retired: Mutex<Option<MailboxReceivers>>,
}

impl Mailbox {
    pub(crate) fn regular(&self) -> Lane<'_, MailboxMessage> {
        self.lane(&self.regular)
    }

    pub(crate) fn priority(&self) -> Option<Lane<'_, MailboxMessage>> {
        self.priority.as_ref().map(|sender| self.lane(sender))
    }

    pub(crate) fn idle_subscribe(&self) -> Option<Lane<'_, ErasedIdleStream>> {
        self.idle_subscribe.as_ref().map(|sender| self.lane(sender))
    }

    fn lane<'a, M>(&'a self, sender: &'a mpsc::Sender<M>) -> Lane<'a, M> {
        Lane {
            sender,
            mailbox: self,
        }
    }

    fn lock_retired(&self) -> MutexGuard<'_, Option<MailboxReceivers>> {
        // The lock is held only to store the receivers or to pop one item, so
        // a poisoned slot is still in a valid state.
        self.retired.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Stores the closed and drained receivers for senders that push later.
    ///
    /// Drains them again, because a sender that found its queue closed before
    /// they were stored has left its message to this drain.
    fn retire(&self, receivers: MailboxReceivers) -> std::thread::Result<()> {
        *self.lock_retired() = Some(receivers);
        self.drain_retired()
    }

    /// Discards what is left in the retired receivers, if there are any yet.
    ///
    /// Items are popped under the lock but dropped outside of it: dropping one
    /// runs user code.
    fn drain_retired(&self) -> std::thread::Result<()> {
        discard_all(|| self.lock_retired().as_mut()?.pop())
    }

    /// The part of [`Lane::after_push`] that no send reaches before the actor
    /// begins to stop.
    #[cold]
    #[inline(never)]
    fn drain_retired_after_late_push(&self) {
        if let Err(panic) = self.drain_retired() {
            resume_unwind(panic);
        }
    }
}

/// One queue of a [`Mailbox`], for sending.
pub(crate) struct Lane<'a, M> {
    sender: &'a mpsc::Sender<M>,
    mailbox: &'a Mailbox,
}

impl<M> Lane<'_, M> {
    /// [`mpsc::Sender::send`]. `Ok` means the message was admitted, not that
    /// the actor will process it.
    ///
    /// Spelled out as the two steps `Sender::send` consists of. Awaiting
    /// `Sender::send` here would nest one more future inside every `tell` and
    /// `ask`, and the code to poll and drop it is repeated at each call site.
    pub(crate) async fn send(self, message: M) -> Result<(), SendError<M>> {
        match self.sender.reserve().await {
            Ok(permit) => {
                // No await point from here on, so cancelling the future cannot
                // separate the push from the look at the queue.
                permit.send(message);
                self.after_push();
                Ok(())
            }
            Err(_) => Err(SendError(message)),
        }
    }

    /// [`mpsc::Sender::try_send`].
    pub(crate) fn try_send(&self, message: M) -> Result<(), TrySendError<M>> {
        self.sender.try_send(message)?;
        self.after_push();
        Ok(())
    }

    /// [`mpsc::Sender::blocking_send`].
    pub(crate) fn blocking_send(&self, message: M) -> Result<(), SendError<M>> {
        self.sender.blocking_send(message)?;
        self.after_push();
        Ok(())
    }

    /// [`mpsc::Sender::is_closed`].
    pub(crate) fn is_closed(&self) -> bool {
        self.sender.is_closed()
    }

    /// [`mpsc::Sender::closed`].
    pub(crate) async fn closed(&self) {
        self.sender.closed().await
    }

    /// Discards the message just pushed if the actor stopped before the push
    /// (see the [module documentation](self)).
    ///
    /// A closed queue alone does not mean that: the priority queue closes at
    /// the start of a graceful stop, while the actor still processes what is in
    /// it. The receivers are not retired at that point, and the message is left
    /// alone.
    #[inline]
    fn after_push(&self) {
        fence(Ordering::SeqCst);
        if self.sender.is_closed() {
            self.mailbox.drain_retired_after_late_push();
        }
    }
}

impl<M> fmt::Debug for Lane<'_, M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.sender.fmt(f)
    }
}

/// The receiving side of an actor's queues, owned by the actor task while it
/// runs.
///
/// A receiver is `None` if its queue was not enabled at spawn, or once a drain
/// has dropped it ([`pop_closed`]). `regular` is always `Some` while the actor
/// runs.
#[derive(Default)]
pub(crate) struct MailboxReceivers {
    pub(crate) regular: Option<mpsc::Receiver<MailboxMessage>>,
    pub(crate) priority: Option<mpsc::Receiver<MailboxMessage>>,
    pub(crate) idle_subscribe: Option<mpsc::Receiver<ErasedIdleStream>>,
}

impl MailboxReceivers {
    /// Closes every queue and discards what is in them. Also returns how many
    /// idle subscriptions were among it.
    fn close_and_drain(&mut self) -> (std::thread::Result<()>, usize) {
        if let Some(rx) = self.regular.as_mut() {
            rx.close();
        }
        if let Some(rx) = self.priority.as_mut() {
            rx.close();
        }
        if let Some(rx) = self.idle_subscribe.as_mut() {
            rx.close();
        }
        // Pairs with the fence in `Lane::after_push`; see the module
        // documentation.
        fence(Ordering::SeqCst);

        let mut idle_subscriptions = 0;
        let result = discard_all(|| {
            let item = self.pop()?;
            if matches!(item, Queued::IdleSubscription(_)) {
                idle_subscriptions += 1;
            }
            Some(item)
        });
        (result, idle_subscriptions)
    }

    /// Takes the next item of the closed queues, `None` if all are empty.
    fn pop(&mut self) -> Option<Queued> {
        if let Some(message) = pop_closed(&mut self.regular) {
            return Some(Queued::Regular(message));
        }
        if let Some(message) = pop_closed(&mut self.priority) {
            return Some(Queued::Priority(message));
        }
        pop_closed(&mut self.idle_subscribe).map(Queued::IdleSubscription)
    }
}

/// Takes the next item of a closed queue.
///
/// Uses `try_recv`, not `recv().await`: this runs after the actor's loop has
/// exited, only needs what is buffered, and must not wait for a sender that
/// holds a permit but has not pushed (that sender discards its own message,
/// see [`Lane::after_push`]). `try_recv` still blocks while another thread
/// is in the middle of a push it has begun.
///
/// Drops the receiver once the queue is empty and no permit is outstanding: a
/// closed queue grants no new permits, so nothing can be pushed any more. Only
/// `recv` reports that state on every tokio version this crate accepts. Between
/// tokio 1.43.4 and 1.52.2, several versions let `try_recv` return
/// `Disconnected` while a permit is still outstanding.
fn pop_closed<M>(queue: &mut Option<mpsc::Receiver<M>>) -> Option<M> {
    let receiver = queue.as_mut()?;
    if let Ok(item) = receiver.try_recv() {
        return Some(item);
    }
    match recv_now(receiver) {
        Some(Some(item)) => Some(item),
        Some(None) => {
            *queue = None;
            None
        }
        None => None,
    }
}

/// Polls `recv` once: `Some(None)` if the channel is closed and empty and no
/// permit is outstanding, `None` if `recv` would wait.
///
/// A poll that finds no item also replaces the waker registered with the
/// channel by a no-op one (a push takes the waker out by itself). A stopping
/// actor needs that for every channel whose sender a reference to it owns: the
/// waker keeps the memory of the finished task allocated, and before tokio 1.53
/// dropping the receiver does not release it.
pub(crate) fn recv_now<M>(receiver: &mut mpsc::Receiver<M>) -> Option<Option<M>> {
    // Unconstrained, because `recv` waits when the task's coop budget is used
    // up, whatever the state of the channel.
    tokio::task::unconstrained(receiver.recv()).now_or_never()
}

/// An item that was accepted into a queue but will never be processed.
enum Queued {
    Regular(MailboxMessage),
    Priority(MailboxMessage),
    IdleSubscription(#[allow(dead_code)] ErasedIdleStream),
}

impl Queued {
    /// If the item is a message whose loss nobody else reports, records a
    /// [`DiscardedAtShutdown`](crate::DeadLetterReason::DiscardedAtShutdown)
    /// dead letter. The caller drops the item next.
    ///
    /// - `tell`-style envelopes (no reply channel) are silent losses — the
    ///   sender already observed `Ok` — so each gets a record.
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
    /// - A stop signal and an idle subscription are not messages; no record.
    fn record_loss(&self) {
        let (message, tell, ask) = match self {
            Queued::Regular(message) => (message, Operation::Tell, Operation::Ask),
            Queued::Priority(message) => (message, Operation::TellPriority, Operation::AskPriority),
            Queued::IdleSubscription(_) => return,
        };
        let MailboxMessage::Envelope {
            payload,
            reply_channel,
            actor_ref,
            ..
        } = message
        else {
            return;
        };
        let operation = match reply_channel {
            None => tell,
            Some(tx) if tx.is_closed() => ask,
            Some(_) => return,
        };
        crate::dead_letter::record_erased(
            actor_ref.id,
            crate::dead_letter::DeadLetterReason::DiscardedAtShutdown,
            operation,
            payload.message_type_name(),
        );
    }
}

/// Discards every item `pop` returns, and returns the first panic.
///
/// Discarding runs user code that can panic: the tracing subscriber and the
/// message's `Drop`. The remaining items are still dropped then, because each
/// one left behind is leaked. They are also still recorded, unless recording is
/// what panicked: a subscriber that panics once would panic for each of them.
fn discard_all(mut pop: impl FnMut() -> Option<Queued>) -> std::thread::Result<()> {
    let mut result = Ok(());
    let mut recording = true;
    while let Some(item) = pop() {
        if recording {
            let recorded = catch_unwind(AssertUnwindSafe(|| item.record_loss()));
            recording = recorded.is_ok();
            result = result.and(recorded);
        }
        result = result.and(catch_unwind(AssertUnwindSafe(|| drop(item))));
    }
    result
}

/// Final-shutdown drain: closes every queue, discards what was accepted but
/// will never be processed (see [`discard_all`]), and retires the receivers
/// into `mailbox` for senders that push later.
///
/// `mailbox` is `None` when no strong reference to the actor is left. Then no
/// sender exists that could still push, and no envelope is queued either, since
/// each one holds a strong reference.
///
/// A panic while discarding is re-raised after all of this is done.
pub(crate) fn shut_down(
    actor_id: Identity,
    mut receivers: MailboxReceivers,
    mailbox: Option<&Mailbox>,
) {
    // Drained before the receivers are shared, so that this task discards
    // everything that was queued when it stopped. A sender only ever gets to
    // discard what was pushed later.
    let (mut result, idle_subscriptions) = receivers.close_and_drain();
    if let Some(mailbox) = mailbox {
        result = result.and(mailbox.retire(receivers));
    }

    if let Err(panic) = result {
        resume_unwind(panic);
    }
    if idle_subscriptions > 0 {
        debug!(
            "Actor {actor_id} dropped {idle_subscriptions} idle subscription(s) queued at shutdown"
        );
    }
}

// A held permit stands for a sender preempted between its two steps:
// `permit.send` is the push, `Lane::after_push` what every `Lane` method does
// next.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::actor_ref::ActorRefInner;
    use crate::dead_letter::{dead_letter_count, lock_counter_for_test};
    use crate::{Actor, ActorRef, ControlSignal, Message, SpawnOptions};
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    use std::sync::Arc;
    use std::task::{Context, Wake, Waker};
    use tokio::sync::oneshot;

    struct Target;

    impl Actor for Target {
        type Args = ();
        type Error = std::convert::Infallible;
        type IdleEvent = ();

        async fn on_start(_: (), _: &ActorRef<Self>) -> Result<Self, Self::Error> {
            Ok(Target)
        }
    }

    /// Counts its drop, then runs `on_drop`.
    struct Msg {
        drops: Arc<AtomicUsize>,
        on_drop: Option<Box<dyn FnOnce() + Send>>,
    }

    impl Msg {
        fn new(drops: &Arc<AtomicUsize>) -> Self {
            Msg {
                drops: Arc::clone(drops),
                on_drop: None,
            }
        }

        fn with_on_drop(drops: &Arc<AtomicUsize>, f: impl FnOnce() + Send + 'static) -> Self {
            Msg {
                drops: Arc::clone(drops),
                on_drop: Some(Box::new(f)),
            }
        }
    }

    impl Drop for Msg {
        fn drop(&mut self) {
            self.drops.fetch_add(1, Ordering::SeqCst);
            if let Some(f) = self.on_drop.take() {
                f();
            }
        }
    }

    impl Message<Msg> for Target {
        type Reply = ();

        async fn handle(&mut self, _: Msg, _: &ActorRef<Self>) {}
    }

    type ReplyReceiver = oneshot::Receiver<Box<dyn std::any::Any + Send>>;

    fn tell(actor: &Arc<ActorRefInner>, msg: Msg) -> MailboxMessage {
        MailboxMessage::Envelope {
            payload: crate::erase_payload::<Target, Msg>(msg),
            reply_channel: None,
            actor_ref: Arc::clone(actor),
            ask_edge: Default::default(),
        }
    }

    /// While the returned receiver is alive and waiting, discarding the envelope
    /// records no dead letter.
    fn ask(actor: &Arc<ActorRefInner>, msg: Msg) -> (MailboxMessage, ReplyReceiver) {
        let (reply_tx, reply_rx) = oneshot::channel();
        let envelope = MailboxMessage::Envelope {
            payload: crate::erase_payload::<Target, Msg>(msg),
            reply_channel: Some(reply_tx),
            actor_ref: Arc::clone(actor),
            ask_edge: Default::default(),
        };
        (envelope, reply_rx)
    }

    /// An actor without a task; the test plays the task.
    fn unspawned() -> (
        Arc<ActorRefInner>,
        MailboxReceivers,
        mpsc::Receiver<ControlSignal>,
    ) {
        let (mailbox, receivers) = channels(4, Some(1), None);
        let (terminate_tx, terminate_rx) = mpsc::channel(1);
        let actor_ref = ActorRef::<Target>::new(
            Identity::new(1, "Target"),
            mailbox,
            terminate_tx,
            #[cfg(feature = "metrics")]
            Arc::new(crate::metrics::MetricsCollector::new()),
        );
        (actor_ref.inner, receivers, terminate_rx)
    }

    #[test]
    fn push_after_the_actor_stopped_is_discarded_by_its_sender() {
        let _counter = lock_counter_for_test();
        let drops = Arc::new(AtomicUsize::new(0));
        let dropped = || drops.load(Ordering::SeqCst);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let options = SpawnOptions::new().with_priority().with_idle();
        let (actor_ref, handle) =
            runtime.block_on(async { crate::spawn_with_options::<Target>((), options) });
        let actor = Arc::clone(&actor_ref.inner);
        let mailbox = &actor.mailbox;
        let priority_lane = mailbox.priority().unwrap();
        let idle_lane = mailbox.idle_subscribe().unwrap();

        let tell_permit = mailbox.regular.try_reserve().unwrap();
        let ask_permit = mailbox.regular.try_reserve().unwrap();
        let stop_permit = mailbox.regular.try_reserve().unwrap();
        let priority_permit = priority_lane.sender.try_reserve().unwrap();
        let idle_permit = idle_lane.sender.try_reserve().unwrap();
        actor_ref.kill();
        runtime.block_on(handle).unwrap();
        let before = dead_letter_count();

        tell_permit.send(tell(&actor, Msg::new(&drops)));
        assert_eq!(dropped(), 0, "nothing but the sender is left to drop it");
        mailbox.regular().after_push();
        assert_eq!(dropped(), 1);
        assert_eq!(dead_letter_count() - before, 1);

        // The reply channel closes, so the caller wakes up and records the dead
        // letter itself.
        let (envelope, mut reply_rx) = ask(&actor, Msg::new(&drops));
        ask_permit.send(envelope);
        mailbox.regular().after_push();
        assert_eq!(dropped(), 2);
        assert!(matches!(
            reply_rx.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        ));
        assert_eq!(dead_letter_count() - before, 1);

        priority_permit.send(tell(&actor, Msg::new(&drops)));
        priority_lane.after_push();
        assert_eq!(dropped(), 3);
        assert_eq!(dead_letter_count() - before, 2);

        // Any value will do for a stream: nothing unboxes it here.
        idle_permit.send(Box::new(Msg::new(&drops)));
        idle_lane.after_push();
        assert_eq!(dropped(), 4);

        stop_permit.send(MailboxMessage::StopGracefully(Arc::clone(&actor)));
        mailbox.regular().after_push();
        assert_eq!(dead_letter_count() - before, 2);

        // No envelope is left to hold the channels alive.
        let weak = Arc::downgrade(&actor);
        drop(actor);
        drop(actor_ref);
        assert_eq!(weak.strong_count(), 0);
    }

    // A graceful stop closes the priority queue and then processes what is in it,
    // so a sender must not discard its message just because the queue is closed.
    #[test]
    fn push_into_a_closed_queue_is_left_to_an_actor_that_is_still_running() {
        let _counter = lock_counter_for_test();
        let drops = Arc::new(AtomicUsize::new(0));
        let (actor, mut receivers, _terminate_rx) = unspawned();
        let priority_lane = actor.mailbox.priority().unwrap();
        let permit = priority_lane.sender.try_reserve().unwrap();

        receivers.priority.as_mut().unwrap().close();
        permit.send(tell(&actor, Msg::new(&drops)));
        priority_lane.after_push();
        assert_eq!(drops.load(Ordering::SeqCst), 0);

        // The actor stops without getting to it.
        let before = dead_letter_count();
        shut_down(actor.id, receivers, Some(&actor.mailbox));
        assert_eq!(drops.load(Ordering::SeqCst), 1);
        assert_eq!(dead_letter_count() - before, 1);
    }

    // The window between the two drains is too short to hit by racing threads.
    #[test]
    fn push_between_the_two_drains_is_discarded_by_the_second() {
        let drops = Arc::new(AtomicUsize::new(0));
        let (actor, mut receivers, _terminate_rx) = unspawned();
        let mailbox = &actor.mailbox;
        let permit = mailbox.regular.try_reserve().unwrap();

        receivers.close_and_drain().0.unwrap();
        let (envelope, _reply_rx) = ask(&actor, Msg::new(&drops));
        permit.send(envelope);
        mailbox.regular().after_push();
        assert_eq!(drops.load(Ordering::SeqCst), 0, "no receivers to drain yet");

        mailbox.retire(receivers).unwrap();
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn panic_while_discarding_leaves_nothing_behind() {
        let drops = Arc::new(AtomicUsize::new(0));
        let (actor, receivers, _terminate_rx) = unspawned();
        let mailbox = &actor.mailbox;
        let late_permit = mailbox.regular.try_reserve().unwrap();

        // `resume_unwind` skips the panic hook, so the test prints nothing.
        let panicking = || Msg::with_on_drop(&drops, || resume_unwind(Box::new("in Drop")));
        let mut reply_receivers = Vec::new();
        for msg in [panicking(), panicking(), Msg::new(&drops)] {
            let (envelope, reply_rx) = ask(&actor, msg);
            assert!(mailbox.regular().try_send(envelope).is_ok());
            reply_receivers.push(reply_rx);
        }

        let id = actor.id;
        let result = catch_unwind(AssertUnwindSafe(|| shut_down(id, receivers, Some(mailbox))));
        assert!(result.is_err(), "the panic must not be swallowed");
        assert_eq!(drops.load(Ordering::SeqCst), 3);

        // The receivers were retired all the same.
        let (envelope, _reply_rx) = ask(&actor, Msg::new(&drops));
        late_permit.send(envelope);
        mailbox.regular().after_push();
        assert_eq!(drops.load(Ordering::SeqCst), 4);
    }

    #[test]
    fn panic_in_a_message_drop_does_not_stop_the_dead_letter_records() {
        let _counter = lock_counter_for_test();
        let drops = Arc::new(AtomicUsize::new(0));
        let (actor, receivers, _terminate_rx) = unspawned();
        let mailbox = &actor.mailbox;
        let panicking = Msg::with_on_drop(&drops, || resume_unwind(Box::new("in Drop")));
        for msg in [panicking, Msg::new(&drops), Msg::new(&drops)] {
            assert!(mailbox.regular().try_send(tell(&actor, msg)).is_ok());
        }

        let before = dead_letter_count();
        let id = actor.id;
        let result = catch_unwind(AssertUnwindSafe(|| shut_down(id, receivers, Some(mailbox))));
        assert!(result.is_err(), "the panic must not be swallowed");
        assert_eq!(drops.load(Ordering::SeqCst), 3);
        assert_eq!(dead_letter_count() - before, 3);
    }

    // Dropping a message runs user code, which may take long or use the same
    // actor again.
    #[test]
    fn late_message_is_dropped_outside_the_lock() {
        let drops = Arc::new(AtomicUsize::new(0));
        let lock_was_free = Arc::new(AtomicBool::new(false));
        let (actor, receivers, _terminate_rx) = unspawned();
        let permit = actor.mailbox.regular.try_reserve().unwrap();
        shut_down(actor.id, receivers, Some(&actor.mailbox));

        let msg = Msg::with_on_drop(&drops, {
            let lock_was_free = Arc::clone(&lock_was_free);
            let actor = Arc::downgrade(&actor);
            move || {
                let actor = actor.upgrade().unwrap();
                let free = actor.mailbox.retired.try_lock().is_ok();
                lock_was_free.store(free, Ordering::SeqCst);
            }
        });
        let (envelope, _reply_rx) = ask(&actor, msg);
        permit.send(envelope);
        actor.mailbox.regular().after_push();

        assert_eq!(drops.load(Ordering::SeqCst), 1);
        assert!(lock_was_free.load(Ordering::SeqCst));
    }

    // The waker of a tokio task keeps the task's memory allocated, and references
    // to a stopped actor can live on for long.
    #[test]
    fn references_to_a_stopped_actor_do_not_hold_its_waker() {
        struct TaskWaker {
            woken: AtomicUsize,
        }
        impl Wake for TaskWaker {
            fn wake(self: Arc<Self>) {
                self.woken.fetch_add(1, Ordering::SeqCst);
            }
        }

        let drops = Arc::new(AtomicUsize::new(0));
        let (actor, mut receivers, _terminate_rx) = unspawned();
        let task = Arc::new(TaskWaker {
            woken: AtomicUsize::new(0),
        });
        let wakers_held = || Arc::strong_count(&task) - 1;
        {
            let waker = Waker::from(Arc::clone(&task));
            let mut cx = Context::from_waker(&waker);
            let regular = receivers.regular.as_mut().unwrap();
            assert!(regular.poll_recv(&mut cx).is_pending());
            let priority = receivers.priority.as_mut().unwrap();
            assert!(priority.poll_recv(&mut cx).is_pending());
        }
        assert_eq!(wakers_held(), 2);

        // Only the receiver that a late push can still reach is kept.
        let priority_lane = actor.mailbox.priority().unwrap();
        let permit = priority_lane.sender.try_reserve().unwrap();
        shut_down(actor.id, receivers, Some(&actor.mailbox));
        let kept = || {
            let retired = actor.mailbox.lock_retired();
            let receivers = retired.as_ref().unwrap();
            (receivers.regular.is_some(), receivers.priority.is_some())
        };
        assert_eq!(kept(), (false, true));
        assert_eq!(wakers_held(), 0);

        let (envelope, _reply_rx) = ask(&actor, Msg::new(&drops));
        permit.send(envelope);
        priority_lane.after_push();
        assert_eq!(drops.load(Ordering::SeqCst), 1);
        assert_eq!(kept(), (false, false));
        assert_eq!(task.woken.load(Ordering::SeqCst), 0);
    }
}
