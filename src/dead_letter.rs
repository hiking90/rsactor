// Copyright 2022 Jeff Kim <hiking90@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Dead Letter Tracking Module
//!
//! This module provides infrastructure for tracking and recording dead letters—
//! messages that could not be delivered to their intended recipients.
//!
//! # Background
//!
//! Dead letters occur when a message cannot be delivered to an actor — or,
//! for `ask`-family operations, when its **reply** is not observed — such as:
//! - The actor's mailbox channel has closed (actor stopped)
//! - A send operation times out before admission, or an ask round-trip times
//!   out before the reply arrives (the message itself may have been delivered
//!   and processed; see [`DeadLetterReason::Timeout`])
//! - The reply channel was dropped before responding
//! - The message was accepted but the actor terminated before processing it
//!   (see [`DeadLetterReason::DiscardedAtShutdown`])
//! - A `blocking_*` call could not start the thread or runtime it sends from
//!   (see [`DeadLetterReason::RuntimeUnavailable`])
//!
//! # Observability
//!
//! Dead letters are always logged with structured fields via `tracing` (the
//! crate is a required dependency; no cargo feature gates this). With the
//! `log` feature enabled and no `tracing` dispatcher set yet in the process, the
//! same event also reaches a [`log`](https://crates.io/crates/log) logger:
//!
//! ```text
//! WARN rsactor::dead_letter: Dead letter: message could not be delivered
//!   actor.id=42
//!   actor.type_name="my_crate::MyActor"
//!   message.type_name="my_crate::PingMessage"
//!   dead_letter.reason=actor stopped
//!   dead_letter.operation="tell"
//! ```
//!
//! # Performance Characteristics
//!
//! Dead letter recording is designed for minimal overhead:
//!
//! | Scenario | Overhead |
//! |----------|----------|
//! | Successful message delivery (hot path) | No recording code; each send checks once whether the queue is closed |
//! | Dead letter, no tracing subscriber | ~5-50 ns (fast check + early return) |
//! | Dead letter, subscriber active | ~1-10 μs (logging + serialization) |
//! | Dead letter, `log` feature, no dispatcher ever set, logger installed | ~1-10 μs (the early return above is replaced by formatting a `log` record) |
//!
//! Key optimizations:
//! - `#[cold]` attribute hints compiler to optimize hot path
//! - `Ordering::Relaxed` for atomic counter (no memory barriers)
//! - Static string references for operation names (no allocation)
//! - `std::any::type_name::<M>()` is compile-time computed (zero runtime cost)
//!
//! # Testing Support
//!
//! When the `test-utils` feature is enabled (or in unit tests), a counter tracks
//! the number of dead letters for verification purposes. Use `dead_letter_count()`
//! and `reset_dead_letter_count()` to inspect and reset this counter.
//!
//! The counter is **process-global**, so under `cargo test`'s default parallel
//! execution dead letters from other tests land in it too, and another test's
//! `reset_dead_letter_count()` can clear your count mid-assertion. Tests that
//! assert an exact value must serialize against every other dead-letter
//! producer (e.g. with `serial_test`); a delta-based check (reset, then assert
//! the relative increase) is only reliable when nothing else runs concurrently.
//!
//! ```toml
//! [dev-dependencies]
//! rsactor = { version = "...", features = ["test-utils"] }
//! ```
//!
//! # Example: Observing Dead Letters
//!
//! ```rust,ignore
//! use rsactor::{spawn, Actor, ActorRef};
//!
//! #[tokio::main]
//! async fn main() {
//!     // Initialize tracing to see dead letter logs
//!     tracing_subscriber::fmt()
//!         .with_env_filter("rsactor=debug")
//!         .init();
//!
//!     // Dead letters are automatically logged when message delivery fails
//!     let (actor_ref, handle) = spawn::<MyActor>(MyActor);
//!     actor_ref.stop().await;
//!     handle.await.unwrap();
//!
//!     // This will log a dead letter warning
//!     let _ = actor_ref.tell(MyMessage).await;
//! }
//! ```
//!
//! # Security Warning
//!
//! **Never enable `test-utils` in production builds!** This feature exposes
//! internal metrics that could be used to:
//! - Monitor message delivery failure rates
//! - Reset monitoring metrics to evade detection
//!
//! For production observability, rely on the structured `tracing::warn!` logs instead.

use crate::{Identity, Operation};

#[cfg(any(test, feature = "test-utils"))]
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(any(test, feature = "test-utils"))]
static DEAD_LETTER_COUNT: AtomicU64 = AtomicU64::new(0);

/// Reason why a message became a dead letter.
///
/// This enum is marked `#[non_exhaustive]` to allow adding new variants
/// in future versions without breaking existing code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DeadLetterReason {
    /// The channel the message was sent to was closed.
    ///
    /// This occurs when attempting to send a message to an actor that is no longer
    /// running, or a priority message to an actor that is stopping gracefully (its
    /// priority channel closes before `on_stop` runs). The actor may have stopped
    /// normally via [`ActorRef::stop`](crate::ActorRef::stop) or terminated abnormally.
    ActorStopped,

    /// A send or ask operation exceeded its timeout.
    ///
    /// Recorded by every timeout-carrying API: `tell_with_timeout`,
    /// `ask_with_timeout`, `tell_priority`, `ask_priority`, and the
    /// `blocking_*` variants.
    ///
    /// **What this means differs by family.** For `tell` operations the
    /// deadline covers mailbox admission only, so a record means the message
    /// was never delivered. For `ask` operations the deadline covers the whole
    /// round-trip (admission + handler execution + reply), so a record means
    /// **no reply was observed in time** — the message may well have been
    /// delivered and fully processed, with any side effects applied, and only
    /// the reply was late. Do not treat an ask-timeout dead letter (or
    /// `dead_letter_count()` (`test-utils` feature)) as proof the handler
    /// did not run — in particular, do not blindly retry non-idempotent
    /// operations on it.
    Timeout,

    /// The reply channel was dropped before a response could be sent.
    ///
    /// For an [`ActorRef::ask`](crate::ActorRef::ask) variant: the handler panicked, or the
    /// actor stopped, was killed or was cancelled before it replied. A handler
    /// that returns `Err` has replied and is not recorded.
    ReplyDropped,

    /// The message was accepted into the actor's mailbox but the actor
    /// terminated before processing it.
    ///
    /// This covers messages still queued when the actor was killed, and
    /// messages admitted to the regular mailbox after a graceful stop signal
    /// (which the actor does not process; a priority message accepted before the
    /// actor dequeues the signal still is). Only `tell` envelopes, and `ask`
    /// envelopes whose caller has already given up (reply receiver closed), are
    /// recorded here. An
    /// `ask` whose caller is still waiting is not: dropping its reply channel
    /// wakes the caller, which records [`ReplyDropped`](Self::ReplyDropped)
    /// instead.
    ///
    /// For a `tell`, the sender observed a successful send (`Ok`), so this
    /// receiver-side record is the only trace of the loss. An `ask` that
    /// timed out after admission (`ask_with_timeout`) already carries a
    /// caller-side [`Timeout`](Self::Timeout) record, so the same message is
    /// recorded twice.
    ///
    /// A send racing the actor's shutdown can be accepted after the final
    /// drain. The sending call then discards and records the message itself, so
    /// this record can appear after the actor's `JoinHandle` has resolved.
    DiscardedAtShutdown,

    /// A `blocking_*` call could not start the dedicated thread or temporary
    /// Tokio runtime it needs, so the message was dropped before reaching the
    /// mailbox.
    ///
    /// Only a call with a timeout, made outside a multi-thread runtime, uses them:
    /// `blocking_tell` / `blocking_tell_priority` with a full mailbox or priority
    /// slot, and `blocking_ask` / `blocking_ask_priority`. Spawning the thread
    /// fails when the process hits its thread limit (`EAGAIN`) or cannot allocate
    /// the thread's stack. The caller receives
    /// [`Error::Runtime`](crate::Error::Runtime) carrying the underlying
    /// [`std::io::Error`].
    RuntimeUnavailable,
}

impl std::fmt::Display for DeadLetterReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DeadLetterReason::ActorStopped => write!(f, "actor stopped"),
            DeadLetterReason::Timeout => write!(f, "timeout"),
            DeadLetterReason::ReplyDropped => write!(f, "reply dropped"),
            DeadLetterReason::DiscardedAtShutdown => write!(f, "discarded at shutdown"),
            DeadLetterReason::RuntimeUnavailable => write!(f, "runtime unavailable"),
        }
    }
}

/// Records a dead letter event with structured logging.
///
/// This function is called automatically by `ActorRef` methods when a message
/// cannot be delivered. It serves two purposes:
///
/// 1. **Observability**: Logs a warning-level event with structured fields
///    for debugging and monitoring (always available via `tracing`).
///
/// 2. **Testing**: When `test-utils` feature is enabled, increments an atomic counter
///    that can be queried via [`dead_letter_count()`] to verify dead letter behavior.
///
/// # Arguments
///
/// * `identity` - The identity of the actor that failed to receive the message
/// * `reason` - Why the message became a dead letter
/// * `operation` - Which operation the record is attributed to. Logged as
///   [`Operation::as_str`](crate::Operation::as_str), so the emitted label and
///   the [`Error::Timeout`](crate::Error::Timeout) variant can never drift.
///
///   **Caller-side records** ([`DeadLetterReason::ActorStopped`],
///   [`DeadLetterReason::Timeout`], [`DeadLetterReason::ReplyDropped`],
///   [`DeadLetterReason::RuntimeUnavailable`]) name
///   the exact public API that failed, so the `blocking_*` variants keep their
///   own labels instead of folding into their async counterparts and a
///   dashboard can tell a blocking call site from an async one; a query that
///   wants both must match either spelling. The `*_with_timeout` methods carry
///   no separate label — they aggregate under their base operation
///   (`tell_with_timeout` records [`Operation::Tell`](crate::Operation::Tell)),
///   because the deadline is a parameter of the same API, not a different one.
///   `ask_join` sends through `ask` and is recorded as `"ask"`.
///
///   **Receiver-side [`DeadLetterReason::DiscardedAtShutdown`] records are the
///   exception.** They are made from the queued envelope alone, by the shutdown
///   drain or by a send that came too late for it. The envelope shows only which
///   mailbox it sat in and whether it carried a reply channel, so the record can
///   only name [`Operation::Tell`](crate::Operation::Tell) /
///   [`Operation::Ask`](crate::Operation::Ask) for the regular mailbox and
///   [`Operation::TellPriority`](crate::Operation::TellPriority) /
///   [`Operation::AskPriority`](crate::Operation::AskPriority) for the priority
///   channel. A message enqueued by `blocking_tell` is recorded as
///   `"tell"` there — filtering shutdown records by a `blocking_*` label finds
///   nothing.
///
/// # Type Parameters
///
/// * `M` - The message type (used for logging the type name)
///
/// # Why `#[cold]`?
///
/// Dead letters are exceptional paths - they occur when something goes wrong.
/// The `#[cold]` attribute hints to the compiler that this function is rarely
/// called, allowing better optimization of the hot path (successful message delivery).
#[cold]
pub(crate) fn record<M>(identity: Identity, reason: DeadLetterReason, operation: Operation) {
    record_erased(identity, reason, operation, std::any::type_name::<M>());
}

/// Type-erased variant of [`record`] for call sites that no longer have the
/// concrete message type — e.g. the shutdown drain, which only holds a
/// `Box<dyn PayloadHandler>` and obtains the type name through
/// `PayloadHandler::message_type_name`.
#[cold]
pub(crate) fn record_erased(
    identity: Identity,
    reason: DeadLetterReason,
    operation: Operation,
    message_type: &'static str,
) {
    #[cfg(any(test, feature = "test-utils"))]
    DEAD_LETTER_COUNT.fetch_add(1, Ordering::Relaxed);

    // Always available - tracing is now a required dependency
    tracing::warn!(
        actor.id = identity.id,
        actor.type_name = identity.name(),
        message.type_name = message_type,
        dead_letter.reason = %reason,
        dead_letter.operation = operation.as_str(),
        "Dead letter: message could not be delivered"
    );
}

/// Returns the total number of dead letters recorded.
///
/// This function is only available when the `test-utils` feature is enabled.
#[cfg(any(test, feature = "test-utils"))]
pub fn dead_letter_count() -> u64 {
    DEAD_LETTER_COUNT.load(Ordering::Relaxed)
}

/// Atomically resets the dead letter counter and returns the value it held.
///
/// The read-and-reset is a single atomic `swap`, so no increment can be lost
/// *between* reading and resetting. Dead letters recorded concurrently with
/// the call still race with it (they land in either the returned value or the
/// fresh count) — serialize generators against this call when exact
/// accounting matters.
///
/// This function is only available when the `test-utils` feature is enabled.
#[cfg(any(test, feature = "test-utils"))]
pub fn reset_dead_letter_count() -> u64 {
    DEAD_LETTER_COUNT.swap(0, Ordering::Relaxed)
}

/// Serializes the unit tests that record dead letters, so that each can check
/// how far it moved the process-global counter.
#[cfg(test)]
pub(crate) fn lock_counter_for_test() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
