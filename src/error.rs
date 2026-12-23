// Copyright 2022 Jeff Kim <hiking90@gmail.com>
// SPDX-License-Identifier: Apache-2.0

use crate::Identity;
use std::time::Duration;

/// Identifies the operation family that produced an [`Error::Timeout`].
///
/// Each async and blocking send/ask method reports its own name here, except
/// that `tell_with_timeout` reports `Tell` and `ask_with_timeout` reports `Ask`.
/// The name does not depend on which internal execution path served the call.
/// Marked `#[non_exhaustive]` so new operations can be added without breaking
/// exhaustive matches — include a `_` arm when matching.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Operation {
    /// [`tell`](crate::ActorRef::tell) / [`tell_with_timeout`](crate::ActorRef::tell_with_timeout).
    Tell,
    /// [`ask`](crate::ActorRef::ask) / [`ask_with_timeout`](crate::ActorRef::ask_with_timeout).
    Ask,
    /// [`tell_priority`](crate::ActorRef::tell_priority).
    TellPriority,
    /// [`ask_priority`](crate::ActorRef::ask_priority).
    AskPriority,
    /// [`blocking_tell`](crate::ActorRef::blocking_tell).
    BlockingTell,
    /// [`blocking_tell_priority`](crate::ActorRef::blocking_tell_priority).
    BlockingTellPriority,
    /// [`blocking_ask`](crate::ActorRef::blocking_ask).
    BlockingAsk,
    /// [`blocking_ask_priority`](crate::ActorRef::blocking_ask_priority).
    BlockingAskPriority,
}

impl Operation {
    /// Returns the stable string label for this operation (e.g. `"tell"`).
    ///
    /// The value matches the public method name and is what the dead-letter
    /// and deadlock-detection subsystems log.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Operation::Tell => "tell",
            Operation::Ask => "ask",
            Operation::TellPriority => "tell_priority",
            Operation::AskPriority => "ask_priority",
            Operation::BlockingTell => "blocking_tell",
            Operation::BlockingTellPriority => "blocking_tell_priority",
            Operation::BlockingAsk => "blocking_ask",
            Operation::BlockingAskPriority => "blocking_ask_priority",
        }
    }
}

impl std::fmt::Display for Operation {
    /// Uses [`Formatter::pad`](std::fmt::Formatter::pad) rather than `write_str` so
    /// format specifiers are honored, for downstream tabular logging where
    /// `{:>24}` must actually pad. Note `pad` also treats a **precision** as a
    /// maximum length, so `{:.10}` truncates — enough to make `BlockingAsk` and
    /// `BlockingAskPriority` render identically. Use [`as_str`](Self::as_str)
    /// when an unabridged, stable label is required.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.pad(self.as_str())
    }
}

/// Identifies which bounded channel produced an [`Error::ChannelFull`].
///
/// Marked `#[non_exhaustive]` so new bounded channels can report a full-buffer
/// error without breaking exhaustive matches — include a `_` arm when matching.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Channel {
    /// The per-actor idle-subscribe buffer used by
    /// [`ActorRef::subscribe_idle`](crate::ActorRef::subscribe_idle).
    IdleSubscribe,
}

impl Channel {
    /// Returns the stable string label for this channel (e.g. `"idle_subscribe"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Channel::IdleSubscribe => "idle_subscribe",
        }
    }
}

impl std::fmt::Display for Channel {
    /// Pads like [`Operation`]'s impl — see its note on `Formatter::pad`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.pad(self.as_str())
    }
}

#[derive(Debug, Clone)]
#[non_exhaustive]
/// Represents errors that can occur in the rsactor framework.
///
/// These errors may be encountered during various actor operations, such as sending messages
/// with [`tell`](crate::actor_ref::ActorRef::tell) or [`ask`](crate::actor_ref::ActorRef::ask),
/// registering a stream with [`subscribe_idle`](crate::actor_ref::ActorRef::subscribe_idle), or
/// calling [`set_default_mailbox_capacity`](crate::set_default_mailbox_capacity).
///
/// This enum is marked `#[non_exhaustive]` so new variants can be added in future versions
/// without breaking existing exhaustive matches — callers should include a `_` arm when
/// matching on `Error`.
pub enum Error {
    /// Error when sending to an actor's channel that has been closed: the actor
    /// has stopped, or has begun to stop. The idle-subscribe channel, and on a
    /// graceful stop the priority channel, close before `on_stop` runs.
    ///
    /// For "channel full" failures see [`Error::ChannelFull`].
    #[non_exhaustive]
    Send {
        /// ID of the actor that failed to receive the message
        identity: Identity,
        /// Additional context about the error.
        ///
        /// Every emitter uses a fixed message, so this is `&'static str`
        /// rather than `String` (no allocation on this failure path).
        details: &'static str,
    },
    /// Error when a bounded channel is currently at capacity.
    ///
    /// Unlike [`Error::Send`] (which means the channel is closed for good), this is a *transient*
    /// failure — the actor is alive and the channel will drain as the runtime makes
    /// progress. [`Error::is_retryable`] returns `true` for this variant.
    ///
    /// **Retry only from outside the target actor.** The saturated buffer is
    /// drained by the actor's own runtime loop, which runs only *between* that
    /// actor's handler invocations (and not at all until `on_start` returns).
    /// A retry loop inside the actor's own `on_start` or message handler
    /// therefore spins forever on a buffer that can never drain — and because
    /// the loop never returns, the actor cannot even be `kill()`ed. From
    /// inside the actor, treat this error as terminal for the current attempt:
    /// spawn with a larger
    /// [`SpawnOptions::with_idle_capacity`](crate::SpawnOptions::with_idle_capacity),
    /// merge sources into one stream, or defer the work to a later handler
    /// invocation.
    ///
    /// Currently emitted only by
    /// [`ActorRef::subscribe_idle`](crate::ActorRef::subscribe_idle) when the bounded
    /// subscribe buffer (default capacity
    /// [`IDLE_SUBSCRIBE_CHANNEL_CAPACITY`](crate::IDLE_SUBSCRIBE_CHANNEL_CAPACITY),
    /// configurable per actor via
    /// [`SpawnOptions::with_idle_capacity`](crate::SpawnOptions::with_idle_capacity))
    /// is saturated; the rejected stream is handed back via
    /// [`IdleSubscribeError`](crate::IdleSubscribeError) so a retry can reuse it.
    #[non_exhaustive]
    ChannelFull {
        /// ID of the actor whose channel was full
        identity: Identity,
        /// Which bounded channel was full.
        channel: Channel,
    },
    /// Error when receiving a response from an actor
    #[non_exhaustive]
    Receive {
        /// ID of the actor that failed to send a response
        identity: Identity,
        /// Additional context about the error.
        ///
        /// Every emitter uses a fixed message, so this is `&'static str`
        /// rather than `String` (no allocation on this failure path).
        details: &'static str,
    },
    /// Error when a request times out
    #[non_exhaustive]
    Timeout {
        /// ID of the actor that timed out
        identity: Identity,
        /// The duration after which the request timed out
        timeout: Duration,
        /// The operation family whose deadline was missed. See [`Operation`]:
        /// [`tell_with_timeout`](crate::ActorRef::tell_with_timeout) reports
        /// [`Operation::Tell`] and [`ask_with_timeout`](crate::ActorRef::ask_with_timeout)
        /// reports [`Operation::Ask`] (the async `tell`/`ask` themselves carry
        /// no deadline); the `*_priority` and `blocking_*` methods report their
        /// own operation, regardless of which execution path served them.
        operation: Operation,
    },
    /// Error when downcasting a reply to the expected type
    #[non_exhaustive]
    Downcast {
        /// ID of the actor that sent the incompatible reply
        identity: Identity,
        /// The expected type name that the downcast failed to match
        expected_type: &'static str,
    },
    /// Error from a runtime-level operation.
    ///
    /// Emitted when a `blocking_*` call with a timeout, made outside a
    /// multi-thread runtime, cannot spawn its dedicated thread or build the
    /// temporary Tokio runtime there, or when that thread panics. When the
    /// thread cannot be spawned or the runtime cannot be built, the message
    /// never reached the mailbox and is also recorded as a
    /// [`RuntimeUnavailable`](crate::dead_letter::DeadLetterReason::RuntimeUnavailable)
    /// dead letter; a worker-thread panic is not recorded, since the message
    /// may already have been admitted. Actor *lifecycle* failures (`on_start` / `on_idle` /
    /// `on_stop`) are **not** reported here — they surface through
    /// [`ActorResult::Failed`](crate::ActorResult) carrying the actor's own
    /// error type.
    #[non_exhaustive]
    Runtime {
        /// ID of the actor the `blocking_*` call was addressed to
        identity: Identity,
        /// Additional context about the error
        details: String,
        /// Underlying cause, when one exists (e.g. the [`std::io::Error`] from
        /// failing to build the runtime). Returned from
        /// [`Error::source`](std::error::Error::source). `None` when the failure
        /// has no chainable source (e.g. a worker-thread panic).
        source: Option<std::sync::Arc<dyn std::error::Error + Send + Sync>>,
    },
    /// Error related to mailbox capacity configuration
    #[non_exhaustive]
    MailboxCapacity {
        /// Static label describing the mailbox capacity issue.
        ///
        /// Every emitter uses a fixed message, so this is `&'static str` rather
        /// than `String` (no allocation on this cold configuration path).
        message: &'static str,
    },
    /// Error when awaiting a JoinHandle fails
    #[non_exhaustive]
    Join {
        /// ID of the actor that spawned the task
        identity: Identity,
        /// The original JoinError from tokio.
        ///
        /// Wrapped in an [`Arc`](std::sync::Arc) because `JoinError` is not
        /// `Clone`; this lets [`Error`] as a whole derive `Clone`. Deref still
        /// gives access to `is_panic()` / `is_cancelled()`.
        source: std::sync::Arc<tokio::task::JoinError>,
    },
    /// Error when a priority channel operation is attempted on an actor that
    /// did not enable the priority channel via [`SpawnOptions::with_priority`](crate::SpawnOptions::with_priority).
    ///
    /// This is a configuration error (not a delivery failure) and is therefore
    /// not recorded as a dead letter. Callers can guard against this with
    /// [`ActorRef::has_priority_channel`](crate::ActorRef::has_priority_channel).
    #[non_exhaustive]
    PriorityChannelNotEnabled {
        /// ID of the actor that does not have a priority channel.
        identity: Identity,
    },
    /// Error when an idle-channel operation (e.g. [`subscribe_idle`](crate::ActorRef::subscribe_idle))
    /// is attempted on an actor that did not enable the idle channel via
    /// [`SpawnOptions::with_idle`](crate::SpawnOptions::with_idle).
    ///
    /// This is a configuration error (not a delivery failure) and is therefore
    /// not recorded as a dead letter. Callers can guard against this with
    /// [`ActorRef::has_idle_channel`](crate::ActorRef::has_idle_channel).
    #[non_exhaustive]
    IdleChannelNotEnabled {
        /// ID of the actor that does not have an idle channel.
        identity: Identity,
    },
}

/// Implementation of the Display trait for Error enum.
///
/// Provides human-readable error messages for each error variant.
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Send { identity, details } => {
                write!(f, "Failed to send message to actor {identity}: {details}")
            }
            Error::ChannelFull { identity, channel } => {
                write!(
                    f,
                    "Bounded channel '{channel}' for actor {identity} is at capacity"
                )
            }
            Error::Receive { identity, details } => {
                write!(
                    f,
                    "Failed to receive reply from actor {identity}: {details}"
                )
            }
            Error::Timeout {
                identity,
                timeout,
                operation,
            } => {
                write!(
                    f,
                    "{operation} operation to actor {identity} timed out after {timeout:?}"
                )
            }
            Error::Downcast {
                identity,
                expected_type,
            } => {
                write!(
                    f,
                    "Failed to downcast reply from actor {identity} to expected type '{expected_type}'"
                )
            }
            Error::Runtime {
                identity, details, ..
            } => {
                write!(f, "Blocking call to actor {identity} failed: {details}")
            }
            Error::MailboxCapacity { message } => {
                write!(f, "Mailbox capacity error: {message}")
            }
            // The `JoinError` is deliberately NOT interpolated here: it is
            // returned from `source()` below, and a `Display` that repeats its
            // own source makes a chain-walking reporter (anyhow, eyre, or the
            // manual loop in `debugging_tips`' example) print the same text
            // twice. Matches how `Error::Runtime` drops its `source` from the
            // message.
            //
            // Note this means `{}` alone no longer shows the panic message —
            // `std::error::Error` has no alternate-flag chain walking, so
            // `{:#}` does not add it either. Callers that want the cause must
            // walk `source()`; see the example on `debugging_tips`.
            Error::Join { identity, .. } => {
                write!(f, "Failed to join spawned task from actor {identity}")
            }
            Error::PriorityChannelNotEnabled { identity } => {
                write!(
                    f,
                    "Priority channel is not enabled for actor {identity}: enable it via SpawnOptions::with_priority()"
                )
            }
            Error::IdleChannelNotEnabled { identity } => {
                write!(
                    f,
                    "Idle channel is not enabled for actor {identity}: enable it via SpawnOptions::with_idle()"
                )
            }
        }
    }
}

/// Implementation of the standard Error trait for rsactor Error enum.
///
/// This allows Error to be used with standard error handling mechanisms.
impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Join { source, .. } => Some(source.as_ref()),
            Error::Runtime {
                source: Some(source),
                ..
            } => Some(source.as_ref()),
            _ => None,
        }
    }
}

impl Error {
    /// Returns whether this error might succeed if retried.
    ///
    /// # ⚠️ Important Caveat
    ///
    /// This method checks the error type only and does **not** account for elapsed time.
    /// If you store an error instance and check `is_retryable()` later, it will still
    /// return `true` for `Timeout` errors even if significant time has passed.
    ///
    /// **Best Practice:** Always use fresh error instances for retry decisions.
    /// Do not cache error instances for later retry logic.
    ///
    /// It also does **not** account for whether the original message was delivered.
    /// A `Timeout` whose `operation` is an ask variant ([`Operation::Ask`],
    /// [`Operation::AskPriority`], [`Operation::BlockingAsk`],
    /// [`Operation::BlockingAskPriority`]) only ends the caller's wait: if the
    /// deadline passed after the message was admitted, the actor still processes
    /// it, and may be doing so or have finished already. Retrying such a timeout
    /// runs the handler again, so retry it only for idempotent messages. A
    /// `Timeout` from a tell variant means the message was never admitted, so
    /// resending it cannot run the handler twice.
    ///
    /// # Retryable Errors
    ///
    /// | Error Type | Retryable | Reason |
    /// |------------|-----------|--------|
    /// | `Timeout` | ✓ Yes | Transient; may succeed with longer timeout. For ask variants the original message may still be processed — retry only idempotent messages |
    /// | `ChannelFull` | ✓ Yes | Transient; bounded buffer drains as actor makes progress |
    /// | `Send` | ✗ No | Actor stopped or stopping; channel permanently closed |
    /// | `Receive` | ✗ No | Reply channel dropped; cannot recover |
    /// | `Downcast` | ✗ No | Type mismatch; programming error |
    /// | `Runtime` | ✗ No | Failed to spawn/build the temporary blocking runtime |
    /// | `MailboxCapacity` | ✗ No | Configuration error |
    /// | `Join` | ✗ No | Task panic or cancellation |
    /// | `PriorityChannelNotEnabled` | ✗ No | Configuration error |
    /// | `IdleChannelNotEnabled` | ✗ No | Configuration error |
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// use rsactor::{ActorRef, Actor, Error, Message};
    /// use std::time::Duration;
    ///
    /// async fn send_with_retry<T, M>(
    ///     actor: &ActorRef<T>,
    ///     msg: M,
    ///     max_attempts: usize,
    /// ) -> Result<(), Error>
    /// where
    ///     T: Actor + Message<M>,
    ///     M: Clone + Send + 'static,
    /// {
    ///     let mut attempts = 0;
    ///     loop {
    ///         // Always get a fresh error from the current attempt. A tell `Timeout`
    ///         // means the message was not admitted, so resending cannot duplicate it.
    ///         match actor.tell_with_timeout(msg.clone(), Duration::from_millis(50)).await {
    ///             Ok(()) => return Ok(()),
    ///             Err(e) if e.is_retryable() && attempts < max_attempts => {
    ///                 attempts += 1;
    ///                 tokio::time::sleep(Duration::from_millis(100 * attempts as u64)).await;
    ///             }
    ///             Err(e) => return Err(e),
    ///         }
    ///     }
    /// }
    /// ```
    #[must_use]
    pub fn is_retryable(&self) -> bool {
        matches!(self, Error::Timeout { .. } | Error::ChannelFull { .. })
    }

    /// Returns actionable debugging tips for this error.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// use rsactor::Error;
    ///
    /// fn log_error(err: &Error) {
    ///     eprintln!("Error: {err}");
    ///     // `Display` never repeats `source()`, so walk the chain explicitly —
    ///     // this is where an `Error::Join`'s panic message lives.
    ///     let mut cause = std::error::Error::source(err);
    ///     while let Some(e) = cause {
    ///         eprintln!("  caused by: {e}");
    ///         cause = e.source();
    ///     }
    ///     for tip in err.debugging_tips() {
    ///         eprintln!("  - {tip}");
    ///     }
    /// }
    /// ```
    #[must_use]
    pub fn debugging_tips(&self) -> &'static [&'static str] {
        match self {
            Error::Send { .. } => &[
                "The target channel is closed - the actor has stopped or has begun to stop",
                "To confirm that the actor has stopped, await `wait_stopped()` or its `JoinHandle`; \
                 `is_alive()` can still return true while `on_stop` runs",
                "Consider using `ActorWeak` for long-lived references",
            ],
            Error::ChannelFull { .. } => &[
                "Transient failure - the actor is alive and its runtime loop drains the buffer",
                "Retry only from OUTSIDE the target actor: the buffer drains between handler \
                 invocations, so a retry loop inside the actor's own on_start/handler spins \
                 forever and cannot be kill()ed",
                "For subscribe_idle specifically, spawn with SpawnOptions::with_idle_capacity(n) \
                 if you regularly fan out more than 32 streams, merge sources into one stream \
                 (futures::stream::select_all), or batch subscriptions across handler invocations",
                "The rejected stream is returned in IdleSubscribeError - reuse it for the retry",
            ],
            Error::Receive { .. } => &[
                "The actor dropped the reply channel before responding",
                "Check if the message handler panicked",
                "The actor was stopped or killed before it processed the message",
            ],
            Error::Timeout {
                operation:
                    Operation::Tell
                    | Operation::TellPriority
                    | Operation::BlockingTell
                    | Operation::BlockingTellPriority,
                ..
            } => &[
                "The message was not admitted: the target mailbox (or priority slot) stayed full for the whole timeout",
                "Check whether the actor processes messages slower than they are sent",
                "Consider a larger mailbox capacity or a longer timeout",
            ],
            Error::Timeout { .. } => &[
                "Consider increasing the timeout duration",
                "Check if the actor is processing a slow operation",
                "Verify there's no deadlock in the message handler",
                "The message may still be processed after the timeout - retry only idempotent messages",
                "Use `tell` instead if you don't need a response",
            ],
            Error::Downcast { .. } => &[
                "The compiler guarantees the reply type, so this is a bug in rsactor, not in the \
                 message handler - please report it",
            ],
            Error::Runtime { .. } => &[
                "Emitted when a blocking_* call fails to build or run its dedicated temporary runtime",
                "Match on `Error::Runtime { source, .. }` and inspect `source` for the underlying cause (e.g. std::io::Error)",
                "This usually indicates OS resource exhaustion (unable to spawn a thread or build a runtime)",
                "Prefer calling blocking_* from within an existing multi-thread runtime, or use the async ask()/tell() APIs",
            ],
            Error::MailboxCapacity { .. } => &[
                "Mailbox capacity must be greater than 0 and at most tokio::sync::Semaphore::MAX_PERMITS",
                "set_default_mailbox_capacity() can only be called once",
                "Call it early in main() before spawning actors",
                "To give one actor type its own capacity, set Actor::MAILBOX_CAPACITY instead - it takes precedence over this process-wide default",
            ],
            Error::Join { .. } => &[
                "The spawned task panicked, or was cancelled by abort() or by the shutdown of its runtime",
                "Run with RUST_BACKTRACE=1 or RUST_BACKTRACE=full for panic details",
                "Match on `Error::Join { source, .. }` and use `source.is_panic()` / `source.is_cancelled()` to distinguish the cause",
                "Check for unwrap(), expect(), or panic!() calls in actor code",
            ],
            Error::PriorityChannelNotEnabled { .. } => &[
                "Spawn the actor with SpawnOptions::new().with_priority() via spawn_with_options()",
                "Use ActorRef::has_priority_channel() to check before sending priority messages",
                "If priority is not required, use the regular tell()/ask() methods instead",
            ],
            Error::IdleChannelNotEnabled { .. } => &[
                "Spawn the actor with SpawnOptions::new().with_idle() via spawn_with_options()",
                "Use ActorRef::has_idle_channel() to check before calling subscribe_idle()",
                "on_idle is only driven when the idle channel is enabled",
            ],
        }
    }
}

/// A Result type specialized for rsactor operations.
///
/// This type is returned by most actor operations like [`tell`](crate::actor_ref::ActorRef::tell),
/// [`ask`](crate::actor_ref::ActorRef::ask), [`ask_join`](crate::actor_ref::ActorRef::ask_join), etc.
///
/// # Examples
///
/// ```rust
/// use rsactor::Result;
///
/// fn actor_operation() -> Result<String> {
///     // ... actor operation logic
///     Ok("success".to_string())
/// }
/// ```
pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    // These exercise `Error`'s own `Display` / `debugging_tips` / `source` /
    // `is_retryable` by constructing variants directly. They live here as unit
    // tests (not in `tests/`) because the variants are `#[non_exhaustive]` and
    // therefore cannot be constructed from an external integration-test crate.
    use super::*;
    use crate::Identity;
    use std::error::Error as StdError;
    use std::time::Duration;

    #[test]
    fn operation_and_channel_labels_round_trip() {
        // `as_str` and `Display` must agree, and the labels are the stable
        // strings the dead-letter and deadlock subsystems log.
        for (op, label) in [
            (Operation::Tell, "tell"),
            (Operation::Ask, "ask"),
            (Operation::TellPriority, "tell_priority"),
            (Operation::AskPriority, "ask_priority"),
            (Operation::BlockingTell, "blocking_tell"),
            (Operation::BlockingTellPriority, "blocking_tell_priority"),
            (Operation::BlockingAsk, "blocking_ask"),
            (Operation::BlockingAskPriority, "blocking_ask_priority"),
        ] {
            assert_eq!(op.as_str(), label);
            assert_eq!(op.to_string(), label);
        }
        assert_eq!(Channel::IdleSubscribe.as_str(), "idle_subscribe");
        assert_eq!(Channel::IdleSubscribe.to_string(), "idle_subscribe");
    }

    #[test]
    fn is_retryable_for_all_variants() {
        let identity = Identity::new(1, "TestActor");

        // Timeout and ChannelFull are the transient (retryable) variants.
        let timeout_err = Error::Timeout {
            identity,
            timeout: Duration::from_secs(1),
            operation: Operation::Ask,
        };
        assert!(timeout_err.is_retryable());

        let channel_full = Error::ChannelFull {
            identity,
            channel: Channel::IdleSubscribe,
        };
        assert!(channel_full.is_retryable());

        // All others are NOT retryable.
        let send_err = Error::Send {
            identity,
            details: "channel closed",
        };
        assert!(!send_err.is_retryable());

        let receive_err = Error::Receive {
            identity,
            details: "channel closed",
        };
        assert!(!receive_err.is_retryable());

        let downcast_err = Error::Downcast {
            identity,
            expected_type: "String",
        };
        assert!(!downcast_err.is_retryable());

        let runtime_err = Error::Runtime {
            identity,
            details: "test error".into(),
            source: None,
        };
        assert!(!runtime_err.is_retryable());

        let mailbox_err = Error::MailboxCapacity {
            message: "invalid capacity",
        };
        assert!(!mailbox_err.is_retryable());
    }

    #[test]
    fn all_errors_have_debugging_tips() {
        let identity = Identity::new(1, "TestActor");

        let errors: Vec<Error> = vec![
            Error::Send {
                identity,
                details: "test",
            },
            Error::Receive {
                identity,
                details: "test",
            },
            Error::Timeout {
                identity,
                timeout: Duration::from_secs(1),
                operation: Operation::Ask,
            },
            Error::Downcast {
                identity,
                expected_type: "String",
            },
            Error::Runtime {
                identity,
                details: "test".into(),
                source: None,
            },
            Error::MailboxCapacity { message: "test" },
        ];

        for err in &errors {
            let tips = err.debugging_tips();
            assert!(!tips.is_empty(), "Missing tips for: {:?}", err);
            for tip in tips {
                assert!(tip.len() > 10, "Tip too short to be useful: {}", tip);
            }
        }
    }

    #[test]
    fn runtime_error_tips_are_specific() {
        let identity = Identity::new(1, "TestActor");
        let err = Error::Runtime {
            identity,
            details: "test".into(),
            source: None,
        };
        let tips = err.debugging_tips();

        let tips_text = tips.join(" ");
        assert!(
            tips_text.contains("blocking"),
            "Runtime tips should mention the blocking_* runtime source"
        );
        assert!(
            tips_text.contains("source"),
            "Runtime tips should point at the chainable source"
        );
    }

    #[test]
    fn downcast_error_debugging_tips() {
        let identity = Identity::new(1, "TestActor");
        let err = Error::Downcast {
            identity,
            expected_type: "String",
        };

        let tips = err.debugging_tips();
        assert!(!tips.is_empty(), "Downcast error should have tips");

        let tips_text = tips.join(" ");
        assert!(
            tips_text.contains("Message") || tips_text.contains("handler"),
            "Downcast tips should mention Message trait or handler"
        );
    }

    #[test]
    fn mailbox_capacity_error_tips() {
        let err = Error::MailboxCapacity {
            message: "capacity must be greater than 0",
        };

        let tips = err.debugging_tips();
        assert!(
            !tips.is_empty(),
            "MailboxCapacity should have debugging tips"
        );

        let tips_text = tips.join(" ");
        assert!(
            tips_text.contains("greater than 0") || tips_text.contains("capacity"),
            "Tips should mention capacity requirements"
        );
        assert!(
            tips_text.contains("set_default_mailbox_capacity") || tips_text.contains("once"),
            "Tips should mention set_default_mailbox_capacity behavior"
        );
    }

    #[test]
    fn operation_and_channel_display_honor_format_specifiers() {
        // `Formatter::write_str` silently ignores width/alignment/fill; these
        // labels are meant for tabular log output, so `Display` must go through
        // `Formatter::pad`.
        assert_eq!(format!("{}", Operation::Ask), "ask");
        assert_eq!(format!("{:>8}|", Operation::Ask), "     ask|");
        assert_eq!(format!("{:<8}|", Operation::Ask), "ask     |");
        assert_eq!(format!("{:*^9}|", Operation::Ask), "***ask***|");
        assert_eq!(
            format!("{:>24}|", Operation::BlockingAskPriority),
            "   blocking_ask_priority|"
        );

        assert_eq!(format!("{}", Channel::IdleSubscribe), "idle_subscribe");
        assert_eq!(
            format!("{:>16}|", Channel::IdleSubscribe),
            "  idle_subscribe|"
        );
    }

    #[test]
    fn error_display_all_variants() {
        let identity = Identity::new(1, "TestActor");

        // Each case pins the variant-specific wording. Asserting only on
        // "non-empty" would let a `Display` that collapsed every variant to one
        // generic string pass, i.e. the test would survive deletion of the
        // behavior it exists to check.
        let cases: Vec<(Error, &[&str])> = vec![
            (
                Error::Send {
                    identity,
                    details: "channel closed",
                },
                &["Failed to send message to actor", "channel closed"],
            ),
            (
                Error::Receive {
                    identity,
                    details: "reply dropped",
                },
                &["Failed to receive reply from actor", "reply dropped"],
            ),
            (
                Error::Timeout {
                    identity,
                    timeout: Duration::from_secs(5),
                    operation: Operation::Ask,
                },
                &["ask", "timed out after", "5s"],
            ),
            (
                Error::Downcast {
                    identity,
                    expected_type: "String",
                },
                &["Failed to downcast reply", "String"],
            ),
            (
                Error::Runtime {
                    identity,
                    details: "panic in handler".into(),
                    source: None,
                },
                &["Blocking call to actor", "failed: panic in handler"],
            ),
            (
                Error::MailboxCapacity {
                    message: "capacity must be > 0",
                },
                &["Mailbox capacity error", "capacity must be > 0"],
            ),
            (
                Error::ChannelFull {
                    identity,
                    channel: Channel::IdleSubscribe,
                },
                &["idle_subscribe", "at capacity"],
            ),
            // These two differ only by their trailing suffix, so a copy-paste
            // swap between them is the realistic failure mode; pin both.
            (
                Error::PriorityChannelNotEnabled { identity },
                &["Priority channel is not enabled", "with_priority()"],
            ),
            (
                Error::IdleChannelNotEnabled { identity },
                &["Idle channel is not enabled", "with_idle()"],
            ),
        ];

        for (err, expected) in &cases {
            let display = format!("{err}");
            for needle in *expected {
                assert!(
                    display.contains(needle),
                    "Display for {err:?} is {display:?}, missing {needle:?}"
                );
            }
        }

        // Every identity-carrying case above must name the actor;
        // MailboxCapacity is the only one of them with no identity to report.
        // (`Error::Join` is covered separately by `error_join_display`.)
        for (err, _) in &cases {
            if matches!(err, Error::MailboxCapacity { .. }) {
                continue;
            }
            let display = format!("{err}");
            assert!(
                display.contains("TestActor"),
                "Display for {err:?} is {display:?}, missing the actor identity"
            );
        }
    }

    #[test]
    fn runtime_error_display_format() {
        let identity = Identity::new(1, "TestActor");
        let error = Error::Runtime {
            identity,
            details: "Test runtime error details".to_string(),
            source: None,
        };

        let display_str = format!("{error}");
        assert!(
            display_str.contains("Blocking call to actor"),
            "Display should mention the blocking call"
        );
        assert!(
            display_str.contains("TestActor"),
            "Display should contain actor name"
        );
        assert!(
            display_str.contains("Test runtime error details"),
            "Display should contain error details"
        );
    }

    #[test]
    fn error_source_returns_none_for_non_join() {
        let identity = Identity::new(1, "TestActor");

        let errors: Vec<Error> = vec![
            Error::Send {
                identity,
                details: "test",
            },
            Error::Receive {
                identity,
                details: "test",
            },
            Error::Timeout {
                identity,
                timeout: Duration::from_secs(1),
                operation: Operation::Ask,
            },
            Error::Downcast {
                identity,
                expected_type: "String",
            },
            Error::Runtime {
                identity,
                details: "test".into(),
                source: None,
            },
            Error::MailboxCapacity { message: "test" },
        ];

        for err in &errors {
            assert!(
                err.source().is_none(),
                "Non-Join error {:?} should have no source",
                err
            );
        }
    }

    #[test]
    fn runtime_error_with_source_exposes_source() {
        let identity = Identity::new(1, "TestActor");
        let io_err = std::io::Error::other("boom");
        let err = Error::Runtime {
            identity,
            details: "Failed to build blocking runtime".into(),
            source: Some(std::sync::Arc::new(io_err)),
        };

        let source = err
            .source()
            .expect("Runtime error with a cause should expose source()");
        assert!(
            source.to_string().contains("boom"),
            "source() should surface the underlying io::Error message"
        );
    }

    #[tokio::test]
    async fn error_join_display() {
        let handle = tokio::spawn(async {
            panic!("test panic for JoinError");
        });
        let join_error = handle.await.unwrap_err();
        let identity = Identity::new(1, "TestActor");

        let error = Error::Join {
            identity,
            source: std::sync::Arc::new(join_error),
        };

        let display = format!("{}", error);
        assert!(display.contains("Failed to join"));
        assert!(display.contains("TestActor"));
        assert!(error.source().is_some(), "Join error should have a source");

        // Regression guard: `Display` must not repeat what `source()` reports,
        // or chain-walking reporters print the panic message twice.
        let source_text = error.source().unwrap().to_string();
        assert!(
            !display.contains(&source_text),
            "Display {display:?} must not embed its own source {source_text:?}"
        );
    }

    #[tokio::test]
    async fn error_join_debugging_tips() {
        let handle = tokio::spawn(async {
            panic!("test panic for debugging tips");
        });
        let join_error = handle.await.unwrap_err();
        let identity = Identity::new(1, "TestActor");

        let error = Error::Join {
            identity,
            source: std::sync::Arc::new(join_error),
        };

        let tips = error.debugging_tips();
        assert!(!tips.is_empty(), "Join error should have debugging tips");

        let tips_text = tips.join(" ");
        assert!(
            tips_text.contains("panic") || tips_text.contains("cancelled"),
            "Join tips should mention panic or cancellation"
        );
        assert!(
            tips_text.contains("RUST_BACKTRACE"),
            "Join tips should mention RUST_BACKTRACE"
        );
    }

    #[tokio::test]
    async fn error_join_is_not_retryable() {
        let handle = tokio::spawn(async {
            panic!("test panic for retryable check");
        });
        let join_error = handle.await.unwrap_err();
        let identity = Identity::new(1, "TestActor");

        let error = Error::Join {
            identity,
            source: std::sync::Arc::new(join_error),
        };

        assert!(!error.is_retryable(), "Join error should not be retryable");
    }
}
