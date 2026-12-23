// Copyright 2022 Jeff Kim <hiking90@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! # rsActor
//! A Simple and Efficient In-Process Actor Model Implementation for Rust
//!
//! `rsActor` is a lightweight, Tokio-based actor framework in Rust focused on providing a simple
//! and efficient actor model for local, in-process systems. It emphasizes clean message-passing
//! semantics and straightforward actor lifecycle management while maintaining high performance for
//! Rust applications.
//!
//! ## Features
//!
//! - **Asynchronous Actors**: Actors run in their own asynchronous tasks.
//! - **Message Passing**: Actors communicate by sending and receiving messages.
//!   - [`tell`](actor_ref::ActorRef::tell): Send a message without waiting for a reply (fire-and-forget).
//!   - [`tell_with_timeout`](actor_ref::ActorRef::tell_with_timeout): Send a message without waiting for a reply, with a specified timeout.
//!   - [`ask`](actor_ref::ActorRef::ask): Send a message and await a reply.
//!   - [`ask_with_timeout`](actor_ref::ActorRef::ask_with_timeout): Send a message and await a reply, with a specified timeout.
//!   - [`blocking_tell`](actor_ref::ActorRef::blocking_tell): Blocking version of `tell` for use in [`tokio::task::spawn_blocking`] tasks or non-async threads.
//!   - [`blocking_ask`](actor_ref::ActorRef::blocking_ask): Blocking version of `ask` for use in [`tokio::task::spawn_blocking`] tasks or non-async threads.
//! - **Priority Channel** (opt-in via [`SpawnOptions::with_priority`]):
//!   A dedicated mpsc channel of fixed capacity 1 that the runtime polls with
//!   higher priority than the regular mailbox but lower priority than the
//!   `kill()` (terminate signal). Use it for short, infrequent control messages
//!   such as health checks and pause/resume. Send via
//!   [`tell_priority`](actor_ref::ActorRef::tell_priority) /
//!   [`ask_priority`](actor_ref::ActorRef::ask_priority). The priority channel
//!   is **off by default**; calls on a non-priority actor return
//!   [`Error::PriorityChannelNotEnabled`].
//! - **Straightforward Actor Lifecycle**: Actors have [`on_start`](Actor::on_start), [`on_idle`](Actor::on_idle),
//!   and [`on_stop`](Actor::on_stop) lifecycle hooks. Idle work is driven by streams subscribed via
//!   [`ActorRef::subscribe_idle`](actor_ref::ActorRef::subscribe_idle) — each yielded event is dispatched to
//!   `on_idle` with `&mut self`, so timer / channel state never gets cancelled by a competing `select!` arm.
//! - **Graceful Shutdown & Kill**: Actors can be stopped gracefully or killed immediately.
//! - **Typed Messages**: Messages are strongly typed, and replies are also typed.
//! - **Macro for Message Handling**:
//!   - [`message_handlers`] attribute macro with `#[handler]` method attributes for automatic message handling (recommended)
//! - **Type Safety Features**: [`ActorRef<T>`] rejects a message without a handler at compile time; at run time
//!   each message, its handler's future and the reply of an `ask` are boxed, and the handler is called through
//!   dynamic dispatch
//! - **Built-in Observability**: logging through the [`tracing`](https://crates.io/crates/tracing)
//!   crate is always compiled in — lifecycle errors, dead letters and handler
//!   errors are emitted whether or not any cargo feature is enabled:
//!   - The `tracing` feature adds [`#[tracing::instrument]`](macro@tracing::instrument)
//!     spans and per-message timing on top
//!   - The `log` feature enables tracing's own `log` bridge, which forwards
//!     tracing's records to the [`log`](https://crates.io/crates/log) crate
//!     until a `tracing` dispatcher is first set in the process
//!   - Structured logs for easier debugging and monitoring. One failed send can emit several
//!     `warn!` events; count failures by the target `rsactor::dead_letter` (an `ask` that timed out
//!     can be recorded a second time, see [`DeadLetterReason::DiscardedAtShutdown`])
//! - **Dead Letter Tracking**: Automatic logging of undelivered messages via [`DeadLetterReason`]:
//!   - All failed message deliveries are logged with actor and message type information
//!     (a send to a priority channel that was not enabled is a configuration error, not a dead letter;
//!     a send whose future is dropped before admission, e.g. by an outer `timeout` or `select!`,
//!     leaves no record)
//!   - Helps identify stopped actors, timeouts, and dropped replies
//!   - A successful delivery runs no recording code; each send only checks once whether the queue is closed
//! - **Enhanced Error Debugging**: Rich error information via [`Error::debugging_tips()`](Error::debugging_tips) and [`Error::is_retryable()`](Error::is_retryable):
//!   - Actionable debugging tips for each error type
//!   - Retry classification for timeout errors
//!
//! ## Core Concepts
//!
//! - **[`Actor`]**: Trait defining actor behavior and lifecycle hooks ([`on_start`](Actor::on_start) required, [`on_idle`](Actor::on_idle) optional).
//! - **[`Message<M>`](actor::Message)**: Trait for handling a message type `M` and defining its reply type.
//! - **[`ActorRef`]**: Handle for sending messages to an actor.
//! - **[`spawn`]**: Function to create and start an actor, returning an [`ActorRef`] and a `JoinHandle`.
//! - **[`ActorResult`]**: Enum representing the outcome of an actor's lifecycle (e.g., completed, failed).
//!
//! ## Getting Started
//!
//! ### Message Handling with `#[message_handlers]`
//!
//! rsActor uses the `#[message_handlers]` attribute macro combined with `#[handler]` method attributes
//! for message handling. This is the recommended approach (implementing [`Message`] directly is
//! also supported) and offers several advantages:
//!
//! - **Selective Processing**: Only methods marked with `#[handler]` are treated as message handlers.
//! - **Clean Separation**: Regular methods can coexist with message handlers within the same `impl` block.
//! - **Automatic Generation**: The macro automatically generates the necessary `Message` trait implementations.
//! - **Type Safety**: Message handler signatures are verified at compile time.
//! - **Reduced Boilerplate**: Eliminates the need to manually implement `Message` traits.
//!
//! ### Option A: Simple Actor with `#[derive(Actor)]`
//!
//! For simple actors that don't need complex initialization logic, use the `#[derive(Actor)]` macro:
//!
//! ```rust
//! use rsactor::{Actor, ActorRef, message_handlers, spawn};
//!
//! // 1. Define your actor struct and derive Actor
//! #[derive(Actor)]
//! struct MyActor {
//!     name: String,
//!     count: u32,
//! }
//!
//! // 2. Define message types
//! struct GetName;
//! struct Increment;
//!
//! // 3. Use message_handlers macro with handler attributes
//! #[message_handlers]
//! impl MyActor {
//!     #[handler]
//!     async fn handle_get_name(&mut self, _msg: GetName, _: &ActorRef<Self>) -> String {
//!         self.name.clone()
//!     }
//!
//!     #[handler]
//!     async fn handle_increment(&mut self, _msg: Increment, _: &ActorRef<Self>) -> () {
//!         self.count += 1;
//!     }
//!
//!     // Regular methods can coexist without the #[handler] attribute
//!     fn get_count(&self) -> u32 {
//!         self.count
//!     }
//! }
//!
//! // 4. Usage
//! # #[tokio::main]
//! # async fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let actor_instance = MyActor { name: "Test".to_string(), count: 0 };
//! let (actor_ref, _join_handle) = spawn::<MyActor>(actor_instance);
//!
//! let name = actor_ref.ask(GetName).await?;
//! actor_ref.tell(Increment).await?;
//! # Ok(())
//! # }
//! ```
//!
//! ### Option B: Custom Actor Implementation with Manual Initialization
//!
//! For actors that need custom initialization logic, implement the `Actor` trait manually:
//!
//! ```rust
//! use rsactor::{Actor, ActorRef, message_handlers, spawn};
//! use anyhow::Result;
//!
//! // 1. Define your actor struct
//! #[derive(Debug)] // Added Debug for printing the actor in ActorResult
//! struct MyActor {
//!     data: String,
//!     count: u32,
//! }
//!
//! // 2. Implement the Actor trait manually
//! impl Actor for MyActor {
//!     type Args = String;
//!     type Error = anyhow::Error;
//!     type IdleEvent = ();
//!
//!     // on_start is required and must be implemented.
//!     // on_idle and on_stop are optional and have default implementations.
//!     async fn on_start(initial_data: Self::Args, actor_ref: &ActorRef<Self>) -> std::result::Result<Self, Self::Error> {
//!         println!("MyActor (id: {}) started with data: '{}'", actor_ref.identity(), initial_data);
//!         Ok(MyActor {
//!             data: initial_data,
//!             count: 0,
//!         })
//!     }
//! }
//!
//! // 3. Define message types
//! struct GetData;
//! struct IncrementMsg(u32);
//!
//! // 4. Use message_handlers macro for message handling
//! #[message_handlers]
//! impl MyActor {
//!     #[handler]
//!     async fn handle_get_data(&mut self, _msg: GetData, _actor_ref: &ActorRef<Self>) -> String {
//!         self.data.clone()
//!     }
//!
//!     #[handler]
//!     async fn handle_increment(&mut self, msg: IncrementMsg, _actor_ref: &ActorRef<Self>) -> u32 {
//!         self.count += msg.0;
//!         self.count
//!     }
//! }
//!
//! // 5. Usage
//! # #[tokio::main]
//! # async fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let (actor_ref, join_handle) = spawn::<MyActor>("initial data".to_string());
//!
//! let current_data: String = actor_ref.ask(GetData).await?;
//! let new_count: u32 = actor_ref.ask(IncrementMsg(5)).await?;
//!
//! actor_ref.stop().await;
//! let actor_result = join_handle.await?;
//! # Ok(())
//! # }
//! ```
//!
//! Both approaches also work with enums, making it easy to create state machine actors:
//!
//! ```rust
//! use rsactor::{Actor, ActorRef, message_handlers, spawn};
//!
//! // Using message_handlers macro approach
//! #[derive(Actor, Clone)]
//! enum StateActor {
//!     Idle,
//!     Processing(String),
//!     Completed(i32),
//! }
//!
//! struct GetState;
//! struct StartProcessing(String);
//! struct Complete(i32);
//!
//! #[message_handlers]
//! impl StateActor {
//!     #[handler]
//!     async fn handle_get_state(&mut self, _msg: GetState, _: &ActorRef<Self>) -> StateActor {
//!         self.clone()
//!     }
//!
//!     #[handler]
//!     async fn handle_start_processing(&mut self, msg: StartProcessing, _: &ActorRef<Self>) -> () {
//!         *self = StateActor::Processing(msg.0);
//!     }
//!
//!     #[handler]
//!     async fn handle_complete(&mut self, msg: Complete, _: &ActorRef<Self>) -> () {
//!         *self = StateActor::Completed(msg.0);
//!     }
//! }
//! ```
//!
//! ## Logging
//!
//! The `tracing` crate is a required dependency, so rsActor always emits its
//! diagnostics — no cargo feature gates them:
//!
//! - `on_start` / `on_idle` / `on_stop` failures (`error!`)
//! - Dead letters, i.e. messages that were not delivered or not processed, and
//!   `ask`s whose reply was not observed: after a timeout the handler may still
//!   have run (`warn!`, see [`DeadLetterReason`])
//! - Errors a handler returns for a `tell` (`error!`), through the
//!   [`Message::on_tell_result`] override that `#[handler]` generates; the
//!   default method logs nothing
//!
//! What differs between applications is who consumes those events.
//!
//! ### With a `tracing` subscriber
//!
//! ```rust,no_run
//! #[tokio::main]
//! async fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     tracing_subscriber::fmt()
//!         .with_max_level(tracing::Level::DEBUG)
//!         .with_target(false)
//!         .init();
//!
//!     // Your existing actor code here...
//!     // Logs are automatically emitted via tracing::warn!, tracing::error!, etc.
//!     Ok(())
//! }
//! ```
//!
//! ```bash
//! cargo run --example basic
//! ```
//!
//! ### With a `log` logger (the `log` feature)
//!
//! Applications built on [`log`](https://crates.io/crates/log) (`env_logger`,
//! `fern`, …) and with no `tracing` dependency of their own would otherwise see
//! nothing — an actor can fail its `on_start` and leave no record. The `log`
//! feature enables tracing's own `log` bridge, so tracing's forwarding rules
//! apply unchanged: the `log` records tracing produces for its events and spans
//! (see [Emitting `log` Records](https://docs.rs/tracing/0.1/tracing/#emitting-log-records)
//! for the exact set, targets and levels) reach the `log` crate, from every
//! crate in the build that emits through `tracing`, **until a `tracing`
//! dispatcher (global or scoped) is first set in the process**. rsactor creates
//! spans only with the `tracing` feature (see
//! [Instrumentation spans](#instrumentation-spans)):
//!
//! ```toml
//! [dependencies]
//! rsactor = { version = "0.18", features = ["log"] }
//! env_logger = "0.11"
//! ```
//!
//! ```rust,ignore
//! fn main() {
//!     // Without `RUST_LOG`, env_logger shows only errors unless told otherwise.
//!     let env = env_logger::Env::default().default_filter_or("warn");
//!     env_logger::Builder::from_env(env).init();
//!     // rsactor's warn!/error! events now arrive as log records.
//! }
//! ```
//!
//! The bridge is tracing's `log` feature, not `log-always`: installing a
//! `tracing` subscriber turns it off for the rest of the process (dropping a
//! scoped default's guard does not turn it back on), so an application is never
//! fed both forms of the same event.
//!
//! ## Instrumentation spans
//!
//! The `tracing` **feature** is narrower than the crate of the same name. It
//! only adds [`#[tracing::instrument]`](macro@tracing::instrument) spans around the
//! lifecycle and message-dispatch paths, plus one DEBUG event per handled
//! message with its processing time. Logging works without it.
//!
//! ```toml
//! [dependencies]
//! rsactor = { version = "0.18", features = ["tracing"] }
//! tracing = "0.1"
//! tracing-subscriber = "0.3"
//! ```
//!
//! ```bash
//! cargo run --example basic --features tracing
//! ```
//!
//! This crate-level documentation provides an overview of [`rsActor`](crate).
//! For more details on specific components, please refer to their individual
//! documentation.

mod error;
pub use error::{Channel, Error, Operation, Result};

mod dead_letter;
pub use dead_letter::DeadLetterReason;

// Re-export test utilities when test-utils feature is enabled
#[cfg(any(test, feature = "test-utils"))]
pub use dead_letter::{dead_letter_count, reset_dead_letter_count};

#[cfg(feature = "metrics")]
mod metrics;
#[cfg(feature = "metrics")]
pub use metrics::MetricsSnapshot;

mod actor_ref;
pub use actor_ref::{ActorRef, ActorWeak, IdleSubscribeError};

mod actor_result;
pub use actor_result::{ActorFailure, ActorResult, FailurePhase};

mod actor;
pub use actor::{Actor, Message};

mod mailbox;

mod handler;
pub use handler::{AskHandler, TellHandler, WeakAskHandler, WeakTellHandler};

mod actor_control;
pub use actor_control::{ActorControl, WeakActorControl};

// Runtime deadlock detection lives in its own module, gated entirely by the
// feature. `CURRENT_ACTOR` and `register_ask_edge` are re-exported at the crate
// root so existing `crate::`-qualified references keep working unchanged.
#[cfg(feature = "deadlock-detection")]
mod deadlock;
#[cfg(feature = "deadlock-detection")]
pub(crate) use deadlock::{register_ask_edge, CURRENT_ACTOR, DEADLOCK_PANIC_PREFIX};

/// Slot type for the deadlock-detection token carried by ask envelopes (see
/// [`deadlock::AskEdgeToken`]). Defined as `()` when the feature is off so
/// envelope construction and destructuring read identically in both builds —
/// `Default::default()` produces the empty slot either way.
#[cfg(feature = "deadlock-detection")]
pub(crate) type AskEdgeSlot = Option<deadlock::AskEdgeToken>;
/// Feature-off stand-in for the deadlock-detection envelope slot.
#[cfg(not(feature = "deadlock-detection"))]
pub(crate) type AskEdgeSlot = ();

use futures::FutureExt;
// Re-export derive macros for convenient access
pub use rsactor_derive::{message_handlers, Actor};

/// Internal function used by derive macros to log handler errors.
///
/// Surfaces a user handler's `Result::Err` value through `tracing::error!`. The
/// `tracing` crate is always a dependency — the `tracing` *feature* only gates
/// `#[tracing::instrument]` spans, not logging — so this routes through the user's
/// configured subscriber unconditionally, exactly like dead-letter logging. Keying
/// the channel on the `tracing` feature instead would be wrong: the feature is
/// unrelated to whether a subscriber exists, so it could send handler errors to
/// `eprintln!` even when the user has a subscriber wired up, or silently drop them
/// when they don't.
///
/// A handler returning `Err` is a genuine actor-side fault (unlike a dropped reply,
/// which is the caller's decision), so `error!` is the appropriate level.
#[doc(hidden)]
pub fn __log_handler_error(
    actor: &dyn std::fmt::Display,
    message_type: &str,
    error: &dyn std::fmt::Display,
) {
    tracing::error!(
        actor = %actor,
        message_type = %message_type,
        "handler returned error: {}", error
    );
}

use actor_ref::ActorRefInner;
use std::marker::PhantomData;
use std::sync::Arc;
use std::{future::Future, sync::atomic::AtomicU64, sync::OnceLock};

use tokio::sync::{mpsc, oneshot};

/// Unique identifier of a spawned actor: a process-wide ID plus the actor's
/// type name.
///
/// # Uniqueness
///
/// The `id` of every Identity handed out by the framework comes from a single
/// process-global counter, so framework-issued identities never collide and
/// internal subsystems (e.g. the `deadlock-detection` wait-for graph) key on
/// `id` alone. [`Identity::new`] exists for constructing identities in tests
/// and in user implementations of [`ActorControl`] — values built with it
/// carry **no uniqueness guarantee** and can collide (`Eq`/`Hash`) with real
/// actors; do not mix hand-built identities into maps keyed by framework
/// identities.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Identity {
    /// Unique ID of the actor
    pub id: u64,
    /// Type name of the actor
    pub type_name: &'static str,
}

impl Identity {
    /// Creates a new `Identity` with the given ID and type name.
    ///
    /// Intended for tests and custom [`ActorControl`] implementations. See the
    /// type-level docs: identities built here carry no uniqueness guarantee.
    pub fn new(id: u64, type_name: &'static str) -> Self {
        Identity { id, type_name }
    }

    /// Returns the type name of the actor.
    pub fn name(&self) -> &'static str {
        self.type_name
    }
}

impl std::fmt::Display for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}(#{})", self.type_name, self.id)
    }
}

/// Type-erased payload handler trait for dynamic message dispatch.
///
/// This trait allows different message types to be handled uniformly within the actor system,
/// enabling storage of various message types in the same mailbox while preserving type safety
/// through the `Message` trait implementation.
///
/// The trait has no type parameter for the actor, and neither does
/// [`MailboxMessage`]. The mailbox channel is therefore one type,
/// `mpsc::Sender<MailboxMessage>`, for every actor, and the channel code, the
/// envelope's drop code and the shutdown drain are not compiled again for each
/// actor type. The actor type is recorded in the implementor
/// ([`Payload`]) and recovered by a downcast in `handle_message`.
pub(crate) trait PayloadHandler: Send {
    /// Handles the message by calling the appropriate handler and optionally sending a reply.
    ///
    /// # Parameters
    /// - `actor`: The actor instance, as `dyn Any`. Its concrete type must be
    ///   the actor type this payload was boxed for.
    /// - `actor_ref`: The sender set of that same actor, for potential self-messaging
    /// - `reply_channel`: Optional channel to send the result back for `ask` operations
    ///
    /// # Panics
    ///
    /// Panics if `actor` is not of the actor type the payload was boxed for.
    /// A payload is boxed by [`erase_payload`] inside an `ActorRef<A>` send
    /// method and written to that reference's own channel, whose only
    /// receiver is the runtime loop of an actor of type `A`, so the types
    /// match for every envelope the loop receives.
    fn handle_message(
        self: Box<Self>,
        actor: &mut (dyn std::any::Any + Send),
        actor_ref: Arc<ActorRefInner>,
        reply_channel: Option<oneshot::Sender<Box<dyn std::any::Any + Send>>>,
    ) -> BoxFuture<'_, ()>;

    /// Type name of the erased message, for diagnostics (dead-letter records
    /// emitted by the shutdown drain, where only the boxed handler remains).
    fn message_type_name(&self) -> &'static str;
}

/// A boxed future that is Send and can be stored in collections.
///
/// This type alias is used throughout the handler traits for object-safe async methods.
/// Identical to `futures::future::BoxFuture`, but spelled out locally so the public
/// signatures name a plain `Pin<Box<dyn Future + Send>>` instead of a `futures` path.
///
/// This is a naming choice only — it does **not** keep `futures` out of the public API
/// surface, which already carries it: [`ActorRef::subscribe_idle`](crate::ActorRef::subscribe_idle)
/// bounds its parameter on `futures::stream::Stream`, and
/// [`IdleSubscribeError::take_stream`](crate::IdleSubscribeError::take_stream) /
/// [`into_parts`](crate::IdleSubscribeError::into_parts) return
/// `futures::stream::BoxStream`. A semver-breaking `futures` release is therefore a
/// breaking change for this crate; genuinely encapsulating it would require wrapping the
/// idle-stream types as well.
pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// An idle-event stream on its way through the idle-subscribe channel.
///
/// The stream's item type is the actor's `IdleEvent`, so the typed
/// [`IdleEventStream<T>`](crate::actor::IdleEventStream) would make the
/// channel type differ per actor. [`ActorRef::subscribe_idle`] boxes the
/// stream once more as `dyn Any` and the runtime loop of the same actor
/// downcasts it back, which costs one allocation per subscription.
pub(crate) type ErasedIdleStream = Box<dyn std::any::Any + Send>;

/// A message of type `T` addressed to an actor of type `A`.
///
/// `A` appears only in the type: it selects which `Message<T>` impl
/// `handle_message` calls. A wrapper is needed because a blanket
/// `impl<A, T> PayloadHandler for T` leaves `A` unconstrained, and one
/// message type can be handled by several actor types. The marker is
/// zero-sized, so boxing a `Payload<A, T>` allocates the same as boxing `T`.
struct Payload<A, T> {
    msg: T,
    _actor: PhantomData<fn(&mut A)>,
}

/// Boxes `msg` as a payload that calls actor `A`'s handler for `T`.
pub(crate) fn erase_payload<A, T>(msg: T) -> Box<dyn PayloadHandler>
where
    A: Actor + Message<T>,
    T: Send + 'static,
{
    Box::new(Payload::<A, T> {
        msg,
        _actor: PhantomData,
    })
}

/// Panics for an item from an actor's queue that was boxed for an actor of
/// another type. See `PayloadHandler::handle_message` and
/// [`unerase_idle_stream`](crate::actor::unerase_idle_stream).
///
/// Out of line and non-generic, like [`reply_not_delivered`], so the code is
/// not repeated in every instantiation of the caller.
#[cold]
#[inline(never)]
pub(crate) fn actor_type_mismatch(item: &'static str) -> ! {
    panic!("rsactor internal error: {item} was delivered to an actor of a type other than the one it was sent to");
}

/// Logs a reply whose caller stopped waiting before the handler finished
/// (`ask_with_timeout` elapsed, the caller's future was cancelled, a hedged
/// request lost the race, ...). That is a normal, caller-driven outcome — not an
/// actor fault. So this logs at `debug`, never `error`, to keep routine
/// timeouts/cancellations out of error-level monitoring. Only the timeout case
/// has a caller-side dead letter; a cancelled `ask` leaves just this record.
#[cold]
#[inline(never)]
fn reply_not_delivered(actor: Identity, message_type: &'static str) {
    tracing::debug!(
        actor = %actor,
        message_type = %message_type,
        "Reply not delivered - receiver no longer waiting"
    );
}

impl<A, T> PayloadHandler for Payload<A, T>
where
    A: Actor + Message<T>,
    T: Send + 'static,
{
    fn handle_message(
        self: Box<Self>,
        actor: &mut (dyn std::any::Any + Send),
        actor_ref: Arc<ActorRefInner>,
        reply_channel: Option<oneshot::Sender<Box<dyn std::any::Any + Send>>>,
    ) -> BoxFuture<'_, ()> {
        let Some(actor) = actor.downcast_mut::<A>() else {
            actor_type_mismatch(std::any::type_name::<T>())
        };
        // `actor_ref` came out of an envelope delivered to an actor of type
        // `A` (checked just above), so it is that actor's sender set.
        let actor_ref = ActorRef::<A>::from_inner(actor_ref);
        async move {
            let result = Message::handle(actor, self.msg, &actor_ref).await;
            if let Some(channel) = reply_channel {
                // `oneshot::Sender::send` fails only when the receiver has been
                // dropped. The success arm is deliberately silent: an event for
                // every delivered reply would add work to every `ask` and
                // carries no diagnostic value.
                if channel.send(Box::new(result)).is_err() {
                    reply_not_delivered(actor_ref.identity(), std::any::type_name::<T>());
                }
            } else {
                <A as Message<T>>::on_tell_result(&result, &actor_ref);
            }
        }
        .boxed()
    }

    fn message_type_name(&self) -> &'static str {
        std::any::type_name::<T>()
    }
}

/// Represents messages that can be sent to an actor's mailbox.
///
/// This enum includes both user-defined messages (wrapped in `Envelope`)
/// and control messages like `StopGracefully`. The `Terminate` control signal
/// is handled through a separate dedicated channel.
///
/// Not generic over the actor type; see [`PayloadHandler`] for why.
pub(crate) enum MailboxMessage {
    /// A user-defined message to be processed by the actor.
    Envelope {
        /// Deadlock-detection slot: the callee-side edge-removal token for an
        /// `ask`, dropped by the runtime right after the reply is sent. Empty
        /// for `tell` envelopes; a plain `()` when the feature is off.
        ///
        /// Must stay the first field: fields drop in this order, and the `Drop` of
        /// the message can take long. An actor that asks the caller back meanwhile
        /// would panic on a cycle that no longer exists if the edge were still there.
        ask_edge: AskEdgeSlot,
        /// The message payload containing the actual message data.
        payload: Box<dyn PayloadHandler>,
        /// Optional channel to send the reply back to the caller (used for `ask` operations).
        reply_channel: Option<oneshot::Sender<Box<dyn std::any::Any + Send>>>,
        /// The receiving actor's sender set, from which the handler's
        /// `&ActorRef<T>` argument is built. Holding it keeps the actor from
        /// terminating by ref-drop while the envelope is queued.
        actor_ref: Arc<ActorRefInner>,
    },
    /// A signal for the actor to stop gracefully after processing existing messages in its mailbox.
    ///
    /// The contained sender set (the one behind the `ActorRef<T>` that called `stop()`) prevents
    /// the actor from being dropped until this message is processed.
    #[allow(dead_code)]
    StopGracefully(Arc<ActorRefInner>),
}

/// Control signals sent through a dedicated high-priority channel.
///
/// These signals are processed with higher priority than regular mailbox messages
/// to ensure timely actor termination even when the mailbox is full.
#[derive(Debug)]
pub(crate) enum ControlSignal {
    /// A signal for the actor to terminate immediately without processing remaining mailbox messages.
    Terminate,
}

/// Global configuration for the default mailbox capacity.
///
/// Set once via `set_default_mailbox_capacity()`. Read at spawn time, and only
/// for actors that neither the spawn site nor
/// [`Actor::MAILBOX_CAPACITY`] gave a capacity.
static CONFIGURED_DEFAULT_MAILBOX_CAPACITY: OnceLock<usize> = OnceLock::new();

/// The mailbox capacity used when neither the spawn site, the actor type's
/// [`Actor::MAILBOX_CAPACITY`], nor
/// [`set_default_mailbox_capacity`] specified one.
pub const DEFAULT_MAILBOX_CAPACITY: usize = 32;

/// The fixed capacity of the priority channel when it is enabled.
///
/// The priority channel is intentionally limited to a single in-flight slot. The slot is
/// released as soon as the actor's runtime loop calls `recv()`, so admission resumes
/// immediately after the actor reaches the next select! iteration. See
/// [`SpawnOptions::with_priority`] for the rationale.
pub(crate) const PRIORITY_CHANNEL_CAPACITY: usize = 1;

/// Default capacity of the idle-subscribe channel used by
/// [`ActorRef::subscribe_idle`](crate::ActorRef::subscribe_idle).
///
/// Subscriptions are rare events (typically a handful per actor, established
/// during `on_start` or in response to occasional control messages), and the
/// runtime drains the channel on every loop iteration. The buffer absorbs
/// bursts that occur **before the runtime enters its select! loop** —
/// specifically, every subscription made inside `on_start` is queued here
/// because the receiver is not polled until `on_start` returns. A capacity of
/// 32 leaves comfortable headroom for fan-out patterns (e.g. one subscription
/// per item in a small config list) without resorting to an unbounded channel.
///
/// `subscribe_idle` uses `try_send` and fails with an
/// [`IdleSubscribeError`] carrying
/// [`Error::ChannelFull`] when the buffer is full, so the failure mode is a
/// loud, actionable error rather than a silent hang. Actors that legitimately
/// need more (e.g. one
/// subscription per item of a large config list, all registered in
/// `on_start`) can raise the per-actor capacity with
/// [`SpawnOptions::with_idle_capacity`], merge sources into one stream
/// before subscribing (e.g. [`futures::stream::select_all()`]), or batch
/// subscriptions across separate handler invocations.
pub const IDLE_SUBSCRIBE_CHANNEL_CAPACITY: usize = 32;

/// Sets the process-wide default buffer size for actor mailboxes.
///
/// This function can only be called successfully once; subsequent calls return
/// an error.
///
/// It is the **third** step of the resolution order documented on
/// [`Actor::MAILBOX_CAPACITY`]: a value set
/// here applies only to actors whose spawn site passed no capacity *and* whose
/// type left `MAILBOX_CAPACITY` at `None`. Prefer the trait constant for a
/// capacity that belongs to one actor type; this setter is for shifting the
/// baseline of a whole process at once.
///
/// # Errors
///
/// Returns [`Error::MailboxCapacity`] if `size` is 0, if `size` exceeds
/// [`tokio::sync::Semaphore::MAX_PERMITS`] (the largest capacity a Tokio
/// mpsc channel accepts), or if a default has already been set.
pub fn set_default_mailbox_capacity(size: usize) -> Result<()> {
    if size == 0 {
        return Err(Error::MailboxCapacity {
            message: "Global default mailbox capacity must be greater than 0",
        });
    }
    if size > tokio::sync::Semaphore::MAX_PERMITS {
        return Err(Error::MailboxCapacity {
            message: "Global default mailbox capacity must not exceed tokio::sync::Semaphore::MAX_PERMITS",
        });
    }

    CONFIGURED_DEFAULT_MAILBOX_CAPACITY
        .set(size)
        .map_err(|_| Error::MailboxCapacity {
            message: "Global default mailbox capacity has already been set",
        })
}

/// Configuration options for spawning an actor.
///
/// `SpawnOptions` is a builder used by [`spawn_with_options`] to configure one
/// spawn: the optional priority and idle channels, and a mailbox capacity for
/// this actor instance.
///
/// A capacity set here overrides the actor type's own
/// [`Actor::MAILBOX_CAPACITY`]. Use it when
/// *this* spawn differs from the type's usual profile; when every instance of a
/// type wants the same capacity, declare it on the type instead, where the
/// rationale can sit next to the handlers that justify it.
///
/// # Examples
///
/// ```rust,no_run
/// use rsactor::{spawn_with_options, SpawnOptions, Actor, ActorRef, message_handlers};
///
/// #[derive(Actor)]
/// struct MyActor;
///
/// struct Ping;
///
/// #[message_handlers]
/// impl MyActor {
///     #[handler]
///     async fn handle_ping(&mut self, _: Ping, _: &ActorRef<Self>) -> () {}
/// }
///
/// # fn main() {
/// let opts = SpawnOptions::new().mailbox_capacity(64).with_priority();
/// let (actor_ref, _join) = spawn_with_options::<MyActor>(MyActor, opts);
/// assert!(actor_ref.has_priority_channel());
/// # }
/// ```
#[non_exhaustive]
#[derive(Debug, Clone)]
pub struct SpawnOptions {
    /// Explicit capacity for the regular mailbox channel, or `None` when the
    /// spawn site expressed no preference. Must be greater than 0 when set.
    /// Set via [`SpawnOptions::mailbox_capacity`].
    ///
    /// Deliberately unresolved until [`spawn_with_options`]: only there is the
    /// actor type known, and [`Actor::MAILBOX_CAPACITY`] sits between this
    /// field and the process-wide default in the resolution order.
    pub(crate) mailbox_capacity: Option<usize>,
    /// Whether to enable the priority channel. When `false` (default) no priority channel
    /// is created and any call to [`tell_priority`](crate::ActorRef::tell_priority) etc.
    /// returns [`Error::PriorityChannelNotEnabled`]. Toggled via
    /// [`SpawnOptions::with_priority`].
    pub(crate) priority_enabled: bool,
    /// Whether to enable the idle-event channel. When `false` (default) no idle-subscribe
    /// channel is created: [`Actor::on_idle`](crate::Actor::on_idle) is never driven and any
    /// call to [`subscribe_idle`](crate::ActorRef::subscribe_idle) fails with an
    /// [`IdleSubscribeError`](crate::IdleSubscribeError) carrying
    /// [`Error::IdleChannelNotEnabled`]. Toggled via [`SpawnOptions::with_idle`].
    ///
    /// Disabling it by default spares the majority of actors (those that never use
    /// `on_idle`) a channel that the runtime's `select!` loop would otherwise poll on
    /// every message.
    pub(crate) idle_enabled: bool,
    /// Capacity of the idle-subscribe channel when it is enabled. Defaults to
    /// [`IDLE_SUBSCRIBE_CHANNEL_CAPACITY`]. Set via
    /// [`SpawnOptions::with_idle_capacity`].
    pub(crate) idle_capacity: usize,
}

impl SpawnOptions {
    /// Creates a new `SpawnOptions` with no mailbox-capacity override and the
    /// priority channel disabled.
    ///
    /// The mailbox capacity is left unset here rather than filled in with the
    /// process-wide default, so that [`Actor::MAILBOX_CAPACITY`] can still take
    /// effect when this `SpawnOptions` reaches [`spawn_with_options`].
    pub fn new() -> Self {
        Self {
            mailbox_capacity: None,
            priority_enabled: false,
            idle_enabled: false,
            idle_capacity: IDLE_SUBSCRIBE_CHANNEL_CAPACITY,
        }
    }

    /// Sets the mailbox capacity for this spawn, overriding both
    /// [`Actor::MAILBOX_CAPACITY`] and the process-wide default. Must be
    /// greater than 0.
    ///
    /// # Panics
    ///
    /// Panics if `n == 0` or `n > tokio::sync::Semaphore::MAX_PERMITS`.
    pub fn mailbox_capacity(mut self, n: usize) -> Self {
        assert!(n > 0, "Mailbox capacity must be greater than 0");
        assert!(
            n <= tokio::sync::Semaphore::MAX_PERMITS,
            "Mailbox capacity must not exceed tokio::sync::Semaphore::MAX_PERMITS"
        );
        self.mailbox_capacity = Some(n);
        self
    }

    /// Enables the priority channel for the spawned actor.
    ///
    /// When enabled, the actor gets a second mpsc channel of fixed capacity 1 that the
    /// runtime polls with higher priority than the regular mailbox but lower than
    /// `kill()`. Use it for short, infrequent control-plane messages such
    /// as health checks or pause/resume signals.
    ///
    /// The capacity is fixed at 1 so the API enforces the intended semantics ("short and
    /// rare"). The single slot is released the moment the actor calls `recv()` on the
    /// channel, so admission resumes immediately at the next select! iteration. Callers
    /// must always pass a [`Duration`](std::time::Duration) so a wedged actor can never
    /// block a sender indefinitely.
    ///
    /// # Runtime requirement: time driver
    ///
    /// The graceful-stop path of a priority-enabled actor drains the priority
    /// channel with a short [`tokio::time`] quiet window, so the hosting
    /// runtime must be built with the time driver enabled (`enable_time()` or
    /// `enable_all()`; `#[tokio::main]`/`#[tokio::test]` enable it by
    /// default). On a runtime without timers, stopping such an actor panics
    /// inside the actor task ("A Tokio 1.x context was found, but timers are
    /// disabled") instead of completing `on_stop`.
    pub fn with_priority(mut self) -> Self {
        self.priority_enabled = true;
        self
    }

    /// Enables the idle-event channel for the spawned actor.
    ///
    /// When enabled, the actor gains the [`subscribe_idle`](crate::ActorRef::subscribe_idle)
    /// channel and its runtime drives [`Actor::on_idle`] for every
    /// event yielded by a subscribed stream. When **disabled** (the default), no such channel
    /// is created: `subscribe_idle` fails with an [`IdleSubscribeError`] carrying
    /// [`Error::IdleChannelNotEnabled`] and `on_idle` is never called.
    ///
    /// Idle support is off by default because it costs a channel that the runtime's
    /// `select!` loop polls on every message — an overhead that only actors using
    /// `on_idle` should pay. Enable it when (and only when) the actor subscribes idle streams.
    pub fn with_idle(mut self) -> Self {
        self.idle_enabled = true;
        self
    }

    /// Enables the idle-event channel with a custom subscribe-buffer capacity
    /// (implies [`with_idle`](Self::with_idle)).
    ///
    /// The buffer must absorb every subscription made before the runtime
    /// enters its select! loop — in particular all `subscribe_idle` calls
    /// issued inside `on_start`, which are only drained after `on_start`
    /// returns. Raise the capacity above the default
    /// ([`IDLE_SUBSCRIBE_CHANNEL_CAPACITY`]) when an actor legitimately
    /// fans out more subscriptions than that in one burst; alternatives are
    /// merging sources into a single stream before subscribing or batching
    /// subscriptions across separate handler invocations.
    ///
    /// # Panics
    ///
    /// Panics if `n == 0` or `n > tokio::sync::Semaphore::MAX_PERMITS`.
    pub fn with_idle_capacity(mut self, n: usize) -> Self {
        assert!(n > 0, "Idle-subscribe capacity must be greater than 0");
        assert!(
            n <= tokio::sync::Semaphore::MAX_PERMITS,
            "Idle-subscribe capacity must not exceed tokio::sync::Semaphore::MAX_PERMITS"
        );
        self.idle_enabled = true;
        self.idle_capacity = n;
        self
    }
}

impl Default for SpawnOptions {
    fn default() -> Self {
        Self::new()
    }
}

/// Spawns a new actor and returns an `ActorRef<T>` to it, along with a `JoinHandle`.
///
/// Takes initialization arguments that will be passed to the actor's [`on_start`](crate::Actor::on_start) method.
/// The `JoinHandle` can be used to await the actor's termination and retrieve
/// the actor result as an [`ActorResult<T>`](crate::ActorResult).
///
/// The mailbox capacity comes from [`Actor::MAILBOX_CAPACITY`],
/// falling back to [`set_default_mailbox_capacity`] and then
/// [`DEFAULT_MAILBOX_CAPACITY`].
///
/// # Panics
///
/// Panics if called outside a Tokio runtime context (this uses [`tokio::spawn`]),
/// or if `T::MAILBOX_CAPACITY` is `Some(0)` or exceeds
/// [`tokio::sync::Semaphore::MAX_PERMITS`].
pub fn spawn<T: Actor>(args: T::Args) -> (ActorRef<T>, tokio::task::JoinHandle<ActorResult<T>>) {
    spawn_with_options(args, SpawnOptions::new())
}

/// Spawns a new actor with a specified mailbox capacity and returns an `ActorRef<T>` to it, along with a `JoinHandle`.
///
/// Takes initialization arguments that will be passed to the actor's [`on_start`](crate::Actor::on_start) method.
/// The `JoinHandle` can be used to await the actor's termination and retrieve
/// the actor result as an [`ActorResult<T>`](crate::ActorResult). Use this version when this
/// particular spawn needs a capacity other than the actor type's own
/// [`Actor::MAILBOX_CAPACITY`], which this argument overrides.
///
/// # Panics
///
/// Panics if `mailbox_capacity == 0` or exceeds
/// [`tokio::sync::Semaphore::MAX_PERMITS`] (via
/// [`SpawnOptions::mailbox_capacity`]), or if called outside a Tokio runtime
/// context. Note the asymmetry with [`set_default_mailbox_capacity`], which
/// returns an `Err` for `0`: a literal zero capacity at a spawn site is a
/// programming error, while the global default is runtime configuration.
pub fn spawn_with_mailbox_capacity<T: Actor>(
    args: T::Args,
    mailbox_capacity: usize,
) -> (ActorRef<T>, tokio::task::JoinHandle<ActorResult<T>>) {
    spawn_with_options(args, SpawnOptions::new().mailbox_capacity(mailbox_capacity))
}

/// Spawns a new actor with the given [`SpawnOptions`] and returns an `ActorRef<T>` along
/// with a `JoinHandle`.
///
/// This is the most general spawn entry point. Use it when you need to enable the
/// priority channel via [`SpawnOptions::with_priority`] or configure both mailbox
/// capacity and priority in a single call.
///
/// The mailbox capacity is resolved here, in the order documented on
/// [`Actor::MAILBOX_CAPACITY`]: `opts`, then the
/// actor type's constant, then [`set_default_mailbox_capacity`], then
/// [`DEFAULT_MAILBOX_CAPACITY`].
///
/// # Panics
///
/// Panics if called outside a Tokio runtime context (this uses [`tokio::spawn`]),
/// or if the resolved capacity is 0 or exceeds
/// [`tokio::sync::Semaphore::MAX_PERMITS`], which only `T::MAILBOX_CAPACITY`
/// can produce — every other path rejects both before reaching here.
pub fn spawn_with_options<T: Actor>(
    args: T::Args,
    opts: SpawnOptions,
) -> (ActorRef<T>, tokio::task::JoinHandle<ActorResult<T>>) {
    // Resolve the mailbox capacity here, where `T` is known. See
    // `Actor::MAILBOX_CAPACITY` for the documented order; the only step that
    // cannot reject 0 up front is the trait constant, since a `const` in a
    // trait impl is not checked until it is read.
    let mailbox_capacity = opts
        .mailbox_capacity
        .or(T::MAILBOX_CAPACITY)
        .or_else(|| CONFIGURED_DEFAULT_MAILBOX_CAPACITY.get().copied())
        .unwrap_or(DEFAULT_MAILBOX_CAPACITY);

    assert!(
        mailbox_capacity > 0,
        "Mailbox capacity must be greater than 0 (check {}::MAILBOX_CAPACITY)",
        std::any::type_name::<T>()
    );

    static ACTOR_IDS: AtomicU64 = AtomicU64::new(1);

    let actor_id = Identity::new(
        ACTOR_IDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        std::any::type_name::<T>(),
    );

    let (mailbox, receivers) = mailbox::channels(
        mailbox_capacity,
        opts.priority_enabled.then_some(PRIORITY_CHANNEL_CAPACITY),
        opts.idle_enabled.then_some(opts.idle_capacity),
    );
    let (terminate_tx, terminate_rx) = mpsc::channel::<ControlSignal>(1);

    #[cfg(feature = "metrics")]
    let metrics = std::sync::Arc::new(metrics::MetricsCollector::new());

    let actor_ref = ActorRef::new(
        actor_id,
        mailbox,
        terminate_tx,
        #[cfg(feature = "metrics")]
        metrics,
    );

    // Fail on a missing runtime before the guard below exists. `tokio::spawn`
    // panics for that too, but tokio 1.22 (the declared minimum) panics while
    // still holding the task future, so the guard would be dropped during
    // that unwind and log a panic record for a task that never existed.
    let _ = tokio::runtime::Handle::current();

    // Build the drain guard here, outside the task future: a task cancelled
    // before its first poll never runs the future's body, but it still drops
    // this captured argument.
    let chans = crate::actor::LifecycleChannels::new(
        actor_id,
        receivers,
        terminate_rx,
        Arc::downgrade(&actor_ref.inner),
    );
    let join_handle = tokio::spawn(crate::actor::run_actor_lifecycle(
        args,
        actor_ref.clone(),
        chans,
    ));

    (actor_ref, join_handle)
}

/// Receiver forms accepted and rejected by `#[handler]` (validated in
/// `rsactor-derive`). Doctests only. They live in this crate because CI runs
/// `cargo test` without `--workspace`, which skips `rsactor-derive`'s own
/// tests, and rustdoc does not collect the `compile_fail` blocks in
/// `tests/derive_macro_tests.rs`.
///
/// Accepted: `&mut self` and `self: &mut Self`.
///
/// ```
/// use rsactor::{message_handlers, spawn, Actor, ActorRef};
///
/// #[derive(Actor)]
/// struct A(u32);
/// struct Shorthand;
/// struct Explicit;
///
/// #[message_handlers]
/// impl A {
///     #[handler]
///     async fn shorthand(&mut self, _: Shorthand, _: &ActorRef<Self>) -> u32 {
///         self.0 += 1;
///         self.0
///     }
///     #[handler]
///     #[allow(clippy::needless_arbitrary_self_type)]
///     async fn explicit(self: &mut Self, _: Explicit, _: &ActorRef<Self>) -> u32 {
///         self.0 += 10;
///         self.0
///     }
/// }
///
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() {
/// let (actor_ref, handle) = spawn::<A>(A(0));
/// assert_eq!(actor_ref.ask(Shorthand).await.unwrap(), 1);
/// assert_eq!(actor_ref.ask(Explicit).await.unwrap(), 11);
/// actor_ref.stop().await;
/// handle.await.unwrap();
/// # }
/// ```
///
/// Rejected with "First parameter must be '&mut self'": `&self`
///
/// ```compile_fail
/// use rsactor::{message_handlers, Actor, ActorRef};
/// #[derive(Actor)]
/// struct A(u32);
/// struct M;
/// #[message_handlers]
/// impl A {
///     #[handler]
///     async fn h(&self, _: M, _: &ActorRef<Self>) -> u32 { self.0 }
/// }
/// # fn main() {}
/// ```
///
/// by-value `mut self` (`A` is `Copy`, the case that compiled before the check
/// and ran the handler on a copy)
///
/// ```compile_fail
/// use rsactor::{message_handlers, Actor, ActorRef};
/// #[derive(Actor, Clone, Copy)]
/// struct A(u32);
/// struct M;
/// #[message_handlers]
/// impl A {
///     #[handler]
///     async fn h(mut self, _: M, _: &ActorRef<Self>) -> u32 { self.0 }
/// }
/// # fn main() {}
/// ```
///
/// `self: &Self`
///
/// ```compile_fail
/// use rsactor::{message_handlers, Actor, ActorRef};
/// #[derive(Actor)]
/// struct A(u32);
/// struct M;
/// #[message_handlers]
/// impl A {
///     #[handler]
///     async fn h(self: &Self, _: M, _: &ActorRef<Self>) -> u32 { self.0 }
/// }
/// # fn main() {}
/// ```
///
/// Each `compile_fail` block above compiles once the receiver check is removed,
/// so it fails only because of that check. `self: Box<Self>` is also rejected,
/// but rustc rejects it without the check, so a block for it would not test
/// anything here.
#[cfg(doctest)]
struct HandlerReceiverDoctests;

/// Compile-time checks that `#[message_handlers]` rejects a second `#[handler]`
/// on a method. With one attribute the method compiles:
///
/// ```
/// use rsactor::{message_handlers, Actor, ActorRef};
/// #[derive(Actor)]
/// struct A(u32);
/// struct M;
/// #[message_handlers]
/// impl A {
///     #[handler(no_log)]
///     async fn h(&mut self, _: M, _: &ActorRef<Self>) -> Result<u32, u32> { Ok(self.0) }
/// }
/// # fn main() {}
/// ```
///
/// Rejected with "duplicate `#[handler]` attribute". Before the check only the
/// first attribute was read, so this compiled and ignored the `no_log`.
///
/// ```compile_fail
/// use rsactor::{message_handlers, Actor, ActorRef};
/// #[derive(Actor)]
/// struct A(u32);
/// struct M;
/// #[message_handlers]
/// impl A {
///     #[handler]
///     #[handler(no_log)]
///     async fn h(&mut self, _: M, _: &ActorRef<Self>) -> Result<u32, u32> { Ok(self.0) }
/// }
/// # fn main() {}
/// ```
#[cfg(doctest)]
struct DuplicateHandlerDoctests;
