# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

`Debug` output and the text returned by `Error::debugging_tips()` are not a
stable interface: they may change in any release, and such changes are not
listed as breaking changes or migration steps. `Display` output, public API,
runtime behavior, dead-letter records and log/`tracing` records are part of the
stable interface, and changes to them are recorded.

## [Unreleased]

## [0.18.0] - 2026-12-24

Every entry compares this release with 0.17.x. Most breaking changes are
reported by the compiler: the error types can now grow without another break,
two string fields of `Error` became enums, and `#[message_handlers]` rejects
some handler forms that 0.17.x accepted. A smaller group compiles unchanged and
behaves differently, mostly while an actor stops.
[Migrating from 0.17.x to 0.18.0](#migrating-from-017x-to-0180) lists the two
groups separately. This release needs Rust 1.85.

### ⚠️ BREAKING CHANGES

- **The minimum supported Rust version is 1.85 (was 1.75).** Cargo refuses to
  build this release with an older compiler. `tokio` 1.54 and the `rand` 0.10
  dev-dependency (used by the examples) both require Rust 1.85. Your crate still
  chooses its own `tokio` version, from 1.22 on (see Changed).
- **Each variant of `Error` is now `#[non_exhaustive]`.** A pattern that names
  all fields of a variant needs `..`, and code outside rsActor can no longer
  construct an `Error`. This lets a later release add a field to a variant
  without a breaking change.
- **`Error::Timeout.operation` and `Error::ChannelFull.channel` are enums**, the
  new `Operation` and `Channel` (were `&'static str`). Comparing them with a
  string literal no longer compiles. `{}` prints the same labels as in 0.17.x;
  `{:?}` prints the variant (`Ask`) instead of the quoted label (`"ask"`).
- **`ActorFailure` and `FailurePhase` are now `#[non_exhaustive]`.** A `match`
  on them needs a `_` arm. This lets a later release report a new lifecycle
  phase without a breaking change. Unlike those of `Error`, the variants can
  still be constructed, for example by a test that builds an `ActorResult`.
- **`Error::Join` no longer prints its cause.** `{}` now gives
  `Failed to join spawned task from actor Worker(#3)`. In 0.17.x the text of the
  `JoinError` followed, including the panic message, so a reporter that walks
  the `source()` chain printed it twice. The cause is still in `source()`.
- **`{}` of a `FailurePhase` honors width and precision.** `{:>10}` now pads and
  `{:.5}` truncates; 0.17.x ignored both.
- **`#[derive(Actor)]` and `#[message_handlers]` name the crate as `::rsactor`**
  (was `rsactor`). That path resolves only through the extern prelude. A crate
  that has the name from a `use` alias (`use actors as rsactor;`) or from the
  re-export of a facade crate (`use facade::rsactor;`) now fails with E0433
  (`rsactor` not found).
- **`#[message_handlers]` takes no arguments, and a method takes `#[handler]`
  only once.** 0.17.x ignored the arguments of `#[message_handlers(no_log)]` and
  every `#[handler(...)]` after the first, so such an option never took effect.
  Both are now errors.
- **`#[handler]` rejects method signatures that compiled in 0.17.x:**
  - A receiver other than `&mut self` or `self: &mut Self`. By-value `mut self`
    compiled for a `Copy` actor and ran the handler on a copy, so every state
    change was lost. `mut self: <type>` compiled with a type that is not written
    as `&mut …`: `&Self`, `&&mut Self`, an alias for `&mut Self`, a parenthesized
    `(&mut Self)` or a `$t:ty` macro fragment. (`self: &mut Self`, which 0.17.x
    rejected, is now accepted.)
  - A type or const parameter on the method, as in
    `async fn handle<A: Actor>(&mut self, _: Ping, _: &ActorRef<A>)`. Lifetime
    parameters are still accepted.
  - A third parameter whose type path does not end in `ActorRef`: an alias
    reached through a module of that name (`&ActorRef::Ref<Self>`) or an
    associated type of a trait of that name.
  - The keyword `impl` anywhere in the message or return type. This concerns
    `impl Trait` on nightly with `#![feature(impl_trait_in_assoc_type)]`, and on
    any toolchain a concrete type written with the keyword, such as a type macro
    call `pick!(impl Reply)`.
- **`#[message_handlers]` copies a handler's `where` predicates onto the
  generated `impl Message<_>`** (see Fixed). A predicate that the impl cannot
  satisfy compiled in 0.17.x and now fails: `where Self: Message<Ping>` on the
  `Ping` handler with E0275, and `where Vec<T>: IntoIterator` on a handler that
  returns `Option<<Vec<T> as IntoIterator>::Item>` with E0277. Lints on the
  predicates are now reported on the impl as well.
- **`#[message_handlers]` copies a handler's `#[cfg(...)]` onto the generated
  `impl Message<_>`** (see Fixed). 0.17.x always generated the impl, and with
  the cfg off it called any other method of the same name. A handler written as
  two cfg variants with `#[handler]` on only one of them therefore compiled in
  both configurations. With the marked variant disabled there is now no impl,
  and sending the message fails with E0277.
- **`#[message_handlers]` matches a handler's error as
  `::core::result::Result::Err`** (was a bare `Err`). A handler that returns an
  enum of your own with an `Err` variant, either an enum named `Result` or any
  type marked `#[handler(result)]`, compiled if that variant was imported
  (`use Outcome::*;`) and now fails with E0308. The bare pattern broke handlers
  that return the standard `Result` next to such an import (see Fixed).
- **`#[message_handlers]` rejects syntax that `syn` 3 does not parse, anywhere
  in the impl block.** That includes methods without `#[handler]` and code that
  a `#[cfg]` disables, but not the arguments of macro calls. The error starts
  with "expected". Known forms that compiled in 0.17.x:
  - on nightly, a `static` closure (`#[coroutine] static || { … }`), and a const
    trait impl spelled `impl const Trait for Type` where the compiler still
    accepts that spelling;
  - on stable, a disabled `pub impl Type { … }` inside a method body, and with
    older compilers such as 1.85 a disabled `static` closure.
- **`ActorRef::drop_priority_sender_for_test` is removed** (`test-utils`
  feature). It dropped one channel sender of a single `ActorRef`. All references
  to an actor now share one set of senders (see Changed), so the state that it
  produced no longer exists.
- **`Error::Runtime` is removed.** In 0.17.x a `blocking_*` call with a timeout,
  made outside a multi-thread runtime, waited on a thread and in a runtime of its
  own. It returned this error when it could not create them, and when that thread
  panicked. The call now waits on the calling thread (see Changed), so nothing
  returns the error any more. Code that names the variant fails with E0599.

### Added

- **`log` feature.** It forwards the `tracing` events and spans to the
  [`log`](https://crates.io/crates/log) crate, for applications that use `log`
  and install no `tracing` subscriber. In 0.17.x such an application saw no
  record of a failed `on_start`, a dead letter or a handler error unless another
  crate enabled `tracing/log`. The feature enables exactly that, and Cargo
  unifies it across the build, so new records from your other dependencies can
  appear as well. Forwarding ends when a `tracing` subscriber is first set.
  Targets and levels follow tracing's
  [Emitting `log` Records](https://docs.rs/tracing/0.1/tracing/#emitting-log-records).
- **`Actor::MAILBOX_CAPACITY`.** With this associated constant (`Option<usize>`,
  default `None`) an actor type declares its own mailbox capacity. The first of
  these that is set applies: `SpawnOptions::mailbox_capacity` or
  `spawn_with_mailbox_capacity`, `Actor::MAILBOX_CAPACITY`,
  `set_default_mailbox_capacity`, `DEFAULT_MAILBOX_CAPACITY`. `Some(0)` panics at
  spawn. Existing `Actor` impls and `#[derive(Actor)]` need no change.
- **`Operation` and `Channel`**, the enums behind `Error::Timeout.operation` and
  `Error::ChannelFull.channel` (see BREAKING CHANGES). Both are
  `#[non_exhaustive]`, have a `const fn as_str()`, and implement `Display`,
  `Debug`, `Clone`, `Copy`, `PartialEq`, `Eq` and `Hash`.
- **`FailurePhase::as_str()`** returns the label of a phase.
- **`ActorResult::into_parts()`** returns `(Option<T>, Option<T::Error>)`, like
  the conversion with `From`, which still works.
- **An ERROR record names the actor whose task ends in a panic**, in `on_start`,
  a message handler, `on_idle` or `on_stop`. The standard panic hook prints only
  the thread and the source location, so an application that drops the
  `JoinHandle` could not tell which actor had ended. The panic is still not
  caught, and the `JoinHandle` resolves to `Err(JoinError)` as before. A live
  actor also emits the record when a panicking thread drops its current-thread
  runtime, as a failing `#[tokio::test]` does.
- **`rsactor-graph`**, a command-line tool in this repository that draws the
  topology of an rsActor application from its source: the actor types, the
  messages they handle, and who holds, spawns and sends to whom, as JSON, DOT or
  SVG. It is not published on crates.io; `cargo install --path rsactor-graph`
  installs it from a checkout. See `rsactor-graph/README.md`.

### Changed

- **Release binaries are smaller.** The channel code and the shared part of
  `tell` and `ask` are no longer compiled again for every actor and message type.
  `ActorRef<T>` and `ActorWeak<T>` keep their type parameter. Measured on two
  programs with 20 actor types and 100 message types each (macOS arm64, rustc
  1.99, `tokio` 1.54.2):

  | actors hold | profile | 0.17.0 | 0.18.0 |
  |---|---|---|---|
  | one integer | `release` + `strip = true` | 4.17 MB | 1.93 MB |
  | one integer | + `lto = "fat"`, `codegen-units = 1` | 1.56 MB | 1.13 MB |
  | collections of a type of their own | `release` + `strip = true` | 4.37 MB | 2.43 MB |
  | collections of a type of their own | + `lto = "fat"`, `codegen-units = 1` | 1.69 MB | 1.21 MB |

  The same holds for the timeout, priority and `blocking_*` send methods: each
  keeps only the boxing of the message and the unboxing of the reply per actor
  and message type, and the rest is compiled once. Measured as the size one
  (actor, message) pair adds for one method, on a program with 64 pairs (macOS
  arm64, rustc 1.99, `tokio` 1.55.0), before and after that change:

  | method | `release` + `strip = true` | + `lto = "fat"`, `codegen-units = 1` |
  |---|---|---|
  | `tell_with_timeout` | 2.0 KB → 0.9 KB | 1.2 KB → 0.8 KB |
  | `ask_with_timeout` | 3.8 KB → 1.1 KB | 2.9 KB → 0.9 KB |
  | `tell_priority` | 2.4 KB → 1.1 KB | 1.2 KB → 1.1 KB |
  | `ask_priority` | 4.1 KB → 1.3 KB | 3.3 KB → 1.0 KB |
  | `blocking_tell` | 10.8 KB → 1.7 KB | 1.7–1.9 KB → 0.5–0.8 KB |
  | `blocking_ask` | 17.1 KB → 2.2 KB | 4.2–5.1 KB → 0.6–0.9 KB |
  | `blocking_tell_priority` | 7.1 KB → 1.7 KB | 2.0 KB → 0.8 KB |
  | `blocking_ask_priority` | 12.1 KB → 2.0 KB | 5.7 KB → 1.0 KB |

  The two values of a range are a call without and with a timeout.

- **`ActorRef<T>` is one pointer** (was 56 bytes on 64-bit targets, 64 with the
  `metrics` feature), and a clone increments one reference count. With `metrics`,
  handling a message takes one atomic increment and decrement less.
- **`ActorWeak::upgrade` returns a reference with the channels requested at
  spawn.** In 0.17.x a reference upgraded while another thread dropped the last
  `ActorRef` could lack the priority or the idle channel although the actor was
  alive. `upgrade()` now returns either `None` or an `ActorRef` whose
  `has_priority_channel()` and `has_idle_channel()` match `SpawnOptions`.
- **The process-wide default mailbox capacity is read when the actor is
  spawned**, not when `SpawnOptions` is constructed. A `SpawnOptions` built before
  the call of `set_default_mailbox_capacity` and used after it now gets the new
  default. Its `Debug` output shows `mailbox_capacity: None` until a capacity is
  set on the options.
- **`ActorRef<T>` and `ActorWeak<T>` implement `Debug` for every actor type**, not
  only for those that implement `Debug` themselves. The output for `ActorWeak`
  prints `inner: (Weak)` in place of its channel fields, so it no longer shows
  whether the actor has a priority or an idle channel.
- **A `blocking_*` call with a timeout always waits on the calling thread.**
  Outside a multi-thread runtime — on a thread without a runtime, or on a
  `spawn_blocking` thread of a `current_thread` runtime — 0.17.x started a thread
  and a temporary runtime for every such call that had to wait. The calling
  thread now waits itself and keeps the deadline, as it does inside a multi-thread
  runtime. For such a call:
  - No thread named `rsactor-blocking` is started, and the call cannot fail
    because the thread or the runtime could not be created (see `Error::Runtime`
    in BREAKING CHANGES).
  - A message that is not admitted is dropped on the calling thread. A panic in
    its `Drop` reaches the caller as a panic (was `Err(Error::Runtime)`), as it
    already did inside a multi-thread runtime and with `timeout: None`.
  - On a thread without a runtime, a `Drop` that calls `tokio::spawn` therefore
    panics, as it already did with `timeout: None`. In 0.17.x it found the
    temporary runtime, where the task never ran (see Fixed).
  - The dead letter and the logs of the call are recorded on the calling thread
    (see Fixed).
- **One message text and one log target changed:**
  - The `Error::Send` that `subscribe_idle` returns for a closed channel reads
    "Idle subscribe channel closed (actor has stopped or is stopping)" (was
    "(actor is no longer alive)"), because the channel closes before `on_stop`
    runs.
  - The DEBUG record "dropped N idle subscription(s) queued at shutdown" has the
    target `rsactor::mailbox` (was `rsactor::actor`).
- **`Error::debugging_tips()` returns different tips for six variants.** `Timeout`
  distinguishes a `tell`, whose message was not admitted, from an `ask`, whose
  message may still be processed, so that only idempotent messages should be
  retried. `Send` no longer claims that the actor has terminated. `Receive` names
  a stop or `kill()` before the message was processed, `Join` names `abort()`,
  `Downcast` names a bug in rsActor instead of one in your handler, and
  `MailboxCapacity` states both bounds.
- **`#[handler]` signature errors point at the offending token** instead of the
  `#[message_handlers]` line. This applies to a `&mut ActorRef<_>` third
  parameter, a type or const parameter on the method, and `impl Trait` in the
  message or return type.
- **The `tokio` requirement is `1.22`** (was `1`). 0.17.x also needs that version,
  but a lockfile with an older one satisfied the requirement and then failed to
  compile.
- **The `tracing` requirement is `0.1.36`** (was `0.1`). 0.17.x also needs that
  version, but a lockfile with an older one satisfied the requirement and then
  failed to compile.
- **The `futures` requirement is `0.3.31`** (was `0.3`), the oldest release a
  newly resolved build can select: every earlier `futures-util` release is
  yanked.
- **`rsactor-derive` depends on `syn` 3** (was 2). The current releases of
  `tokio-macros`, `futures-macro` and `tracing-attributes` use `syn` 3 too, so a
  newly resolved build no longer compiles `syn` 2 for rsActor. `syn` 3 needs
  `proc-macro2` 1.0.91 and `quote` 1.0.35, so those requirements were raised as
  well (were `1.0`). For the syntax that `syn` 3 rejects, see BREAKING CHANGES.
- The published crate no longer contains `book/`, `skills/`, `.github/` and
  `.vscode/`.

### Fixed

**Stopping an actor:**

- **A send racing the actor's shutdown could leak its message, and an `ask`
  could wait forever.** If a sender on another thread had taken a mailbox slot
  but stored its message only after the actor had emptied the mailbox and
  stopped, nothing discarded that message. `ask` and `blocking_ask(msg, None)`
  then never returned, and the `ask` variants with a timeout waited for all of
  it. This affected every send method, `stop` and `subscribe_idle`. The sending
  call now discards such a message itself: a `tell` returns `Ok` and records a
  `DiscardedAtShutdown` dead letter, like any message accepted but not
  processed, and an `ask` returns `Error::Receive` and records `ReplyDropped`.
- **`kill()` could go unnoticed while other threads kept calling
  `subscribe_idle`.** Between `on_start` and its message loop the actor installed
  queued streams until the queue was empty, and neither looked for `kill()` nor
  yielded to the runtime meanwhile. The message loop now installs the streams and
  looks for `kill()` before each one. Streams subscribed during `on_start` are
  still installed before the first regular message and the first idle event.
  Present since 0.16.0.
- **An idle stream that is always ready kept the actor from yielding.** With such
  a stream and an `on_idle` that awaits nothing, no other task ran on the same
  worker thread; on a current-thread runtime that includes the task that would
  call `kill()`. With `tokio` older than 1.44 the actor also stopped looking at
  `kill()` and at its mailbox once its cooperative budget was used up. The actor
  now yields after every 256 idle events. With such a `tokio`, up to 256 idle
  events can still run ahead of a `kill()` and of waiting messages. Present since
  0.16.0.
- **`kill()` could be lost if a `stop()`, or the drop of the last `ActorRef`,
  followed it at once.** The actor could see the second one first. It then
  processed the priority messages in its queue, passed `killed = false` to
  `on_stop` and reported `killed: false`. The same could happen to a `kill()`
  followed by a `stop()` if another thread was inside `kill()` at that moment.
  The `kill()` now takes effect in both cases.
- **A panic in the `Drop` of a leftover message or of an idle stream cut the
  shutdown short:**
  - The actor (or the `on_start` error) was leaked, so its own `Drop` did not
    run. A `tracing` subscriber that panics on a dead-letter record had the same
    effect.
  - Messages queued behind the panicking one got no dead letter, and other idle
    streams were leaked with the `ActorRef`s and channel ends that they owned.
  - A second such panic aborted the process. So did one in the `Drop` of a
    stream, of the actor or of a lifecycle error while the actor task was already
    unwinding.

  Each of these values is now dropped, each such `tell` is recorded as
  `DiscardedAtShutdown` (unless the subscriber panics on a record), and the first
  panic reaches the `JoinHandle` as `Err(JoinError)`. A second panic in the `Drop`
  of a value that belongs to the panicking call itself (its message, `args`,
  event or reply) still aborts.
- **An actor task cancelled before its first poll dropped its queued `tell`s
  without a dead letter**, for example after `JoinHandle::abort()` or a runtime
  shutdown right after `spawn`. They are now recorded as `DiscardedAtShutdown`.
- **A remaining `ActorRef` kept the memory of a stopped actor's task allocated**
  with `tokio` older than 1.53. It no longer does, on any `tokio` version that
  this crate accepts.

**Sending:**

- **`blocking_*` calls with a timeout could wait forever.** On a multi-thread
  runtime the deadline was kept by the caller's runtime, and each blocked call
  made from a task holds one of its threads. Once the calls held every worker and
  used up `max_blocking_threads` (512 by default), no deadline passed and no actor
  on that runtime ran. The calling thread now keeps the deadline itself. Such a
  call also no longer panics when the caller's runtime has no time driver or shuts
  down during the call. With `timeout: None` the runtime still stops in that case;
  see the "Worker-pool caveat" of `blocking_ask`.
- **An undelivered message that panicked in its `Drop` left no dead letter.**
  `tell`, `ask`, `ask_priority` and the methods built on them dropped a message
  for a stopped actor before they recorded the `ActorStopped` dead letter. The
  record now comes first, as it already did in `tell_priority`, `blocking_tell`
  and `blocking_tell_priority`. The caller still gets the panic of the message. If
  the `tracing` subscriber panics on the record as well, the process now aborts,
  as it already did in those three methods. A message dropped because a timeout
  expired is not covered: a panic in its `Drop` still prevents the `Timeout` dead
  letter.
- **A message that a `blocking_*` call with a timeout could not send was dropped
  in a runtime made for the call**, if the call was made outside a multi-thread
  runtime. A task that its `Drop` spawned never ran, and nothing reported that;
  this included a caller on a `spawn_blocking` thread of a `current_thread`
  runtime, whose own runtime should have run the task. The call also returned
  only after blocking work started by the `Drop` (`spawn_blocking`) had finished,
  whatever its timeout. The message is now dropped on the calling thread: the
  task runs on the caller's runtime, and the call returns at its deadline.
- **The dead letter and the logs of such a call were outside the caller's
  `tracing` span**, and a subscriber installed with
  `tracing::subscriber::with_default` did not receive them, because the thread
  made for the call recorded them. The calling thread now records them, in its
  current span and to its subscriber.

**Deadlock detection:**

- **`deadlock-detection` missed two kinds of deadlock**, which hung or waited for
  their timeout. Both now panic:
  - a `blocking_ask` cycle, or a `blocking_tell(msg, None)` to the actor's own
    full mailbox, in an `on_start`, `on_idle` or `on_stop` written as a plain `fn`
    that returns a future, if the call is made before the future is returned;
  - a `blocking_ask(msg, None)` cycle made in `block_in_place` with a
    `current_thread` runtime entered.
- **`deadlock-detection` panicked on an `ask_priority` that would have failed at
  once.** A graceful stop closes the priority channel before `on_stop` runs, so an
  `ask_priority` or `blocking_ask_priority` to the stopping actor returns
  `Error::Send` without waiting. With the feature it was registered as a wait
  first, and panicked if the `on_stop` was waiting for the caller in an `ask` or
  made the call itself. An `ask` of any kind that timed out or was cancelled while
  waiting for room in the queue also stayed registered while its message was
  dropped, and a timed-out `ask_priority` until its dead letter was recorded, so
  an actor that asked the caller back in the meantime panicked. Neither happens
  any more. A narrower false positive remains; see "Limitations" in
  `docs/deadlock_detection.md`.

**Configuration and metrics:**

- **`set_default_mailbox_capacity` accepted capacities above
  `tokio::sync::Semaphore::MAX_PERMITS`** and returned `Ok`, after which every
  spawn that used that default panicked. It now returns `Error::MailboxCapacity`.
  `SpawnOptions::mailbox_capacity` and `with_idle_capacity` panic at the builder
  call for such a value.
- **`last_activity` reported an active actor as idle** (`metrics` feature) when
  the wall clock read before `UNIX_EPOCH` + 1 ms.

**Macros:**

- **A `#[cfg(...)]` on a `#[handler]` method did not reach its generated
  `impl Message<_>`.** With the cfg off, the impl still called the removed method,
  so a feature-gated handler failed to compile unless another method had the same
  name. The cfg is now copied onto the impl.
- **A `where` clause on a `#[handler]` method did not reach its generated
  `impl Message<_>`.** A bound that the impl block lacked (`where T: Clone` on one
  handler of a generic actor) failed with E0277. The predicates are now copied
  onto the impl, except those that name a lifetime parameter of the method.
- **`#[handler]` did not recognize a `Result` return type passed on by a
  `macro_rules!` macro.** A handler with a return type written as a `$ret:ty`
  fragment, or in parentheses, got no automatic error log for a failed `tell`.
  Both forms are now recognized; see
  [Migrating from 0.17.x to 0.18.0](#migrating-from-017x-to-0180). A third
  parameter whose type comes from such a fragment was rejected even if it was
  `&ActorRef<Self>`; it is now accepted.
- **Names at the call site could break the generated code.** A crate module named
  `std`, an `Ok` or `Err` brought into scope by an import such as
  `use Status::*;`, or an enum actor with a variant named `Args`, `Error` or
  `Reply` made `#[derive(Actor)]` or `#[message_handlers]` fail. The generated
  code no longer uses paths that these names can shadow.
- **The macros reported `deprecated` where you had allowed it.** A deprecated
  actor, message or handler produced a warning on the generated impl that
  `#[allow(deprecated)]` on the item did not silence. The impl now carries that
  attribute if the actor type, the handler method or its impl block is
  `#[deprecated]` or allows the lint. Otherwise nothing is added, so
  `#![forbid(deprecated)]` keeps working.
- **Pedantic clippy lints fired on code that the macros require.**
  `#[derive(Actor)]` no longer triggers `clippy::unused_async_trait_impl` (Rust
  1.98+), and a `#[handler]` method whose body contains no `await` no longer
  triggers `clippy::unused_async`. Such a handler still triggers
  `unused_async_trait_impl`, which is a clippy false positive
  ([rust-clippy#17772](https://github.com/rust-lang/rust-clippy/issues/17772));
  until clippy is fixed, add `#![allow(clippy::unused_async_trait_impl)]` to the
  crate. For `expect` and `forbid` of these lints see
  [Migrating from 0.17.x to 0.18.0](#migrating-from-017x-to-0180).

### Documentation

Apart from the cases listed under Fixed, 0.17.x already behaves as described here;
only its documentation was wrong or missing.

- **When `on_stop` runs.** A handler that returns `Err` does not end the actor, so
  `on_stop` still runs later. After a panic or a cancellation of the task it does
  not run: the actor is dropped, queued `tell`s become `DiscardedAtShutdown` dead
  letters and a waiting `ask` gets `Error::Receive`. Under `panic = "abort"` none
  of this happens.
- **What `stop()` discards.** Only regular messages sent after `stop()` are
  discarded; a priority message accepted before the actor dequeues the stop signal
  is still processed. The priority and idle-subscribe channels close before
  `on_stop` runs in a graceful stop. `Error::Send`, the `ActorStopped` dead letter
  and an `upgrade()` that returns `None` therefore do not prove that the actor has
  terminated.
- **Calls that wait for the actor itself.** In the actor's own handler or
  lifecycle hook, `ask` and `ask_join` never return, even with an empty mailbox,
  and `ask_with_timeout` waits for its whole timeout; with `deadlock-detection`
  these three panic. `wait_stopped()` never completes there. The async methods are
  not a way out of a self-call or a cycle made with a `blocking_*` method.
- **Panics of the send methods.** The `*_with_timeout` methods, and the
  `*_priority` methods of an actor with a priority channel, panic when polled
  outside a Tokio runtime or in one without a time driver. `blocking_tell` and
  `blocking_tell_priority` can panic even with room in the queue: a panic in the
  `Drop` of a message that this call itself discards reaches the caller. The
  `blocking_*` methods now share one description of their panics.
- **What `deadlock-detection` sees.** It tracks calls made directly in a handler
  or a lifecycle hook, not those of a task or thread that the handler waits for,
  such as one from `tokio::spawn` or `spawn_blocking`; a cycle through these hangs.
  It does not detect `wait_stopped()` on the actor itself. An `ask` that closes a
  cycle panics even if an outer `select!` or `timeout` would have ended the wait.
- **Dead letters.** `ReplyDropped` covers a stop, a `kill()` or a cancellation
  before the reply, not a handler that returned `Err`. A send whose future is
  dropped before admission leaves no dead letter. A message discarded at shutdown
  is labelled by its channel (`"tell"`, `"ask"`, `"tell_priority"`,
  `"ask_priority"`), also if a `blocking_*` method sent it.
- **`ActorResult`.** `Failed { killed: false, .. }` also covers `on_start` and
  `on_idle` errors, for which nobody requested a stop, and `is_stop_failed()` also
  an `on_stop` error after `kill()`. The supervision example restarted the actor
  without looking at the `on_stop` error of `OnIdleThenOnStop`.
- **Metrics.** `message_count` and the processing times include messages whose
  handler returned `Err`. The idle processing times cover successful `on_idle`
  calls only, and `last_activity` is truncated to whole milliseconds.
- **The `tracing` feature does not switch logging on.** The `tracing` crate is a
  required dependency and always logs. The feature adds only spans and one DEBUG
  event per handled message with its processing time.
- **`futures` types are part of the public API** (`subscribe_idle`,
  `IdleSubscribeError`), so a breaking `futures` release breaks this crate too.
  The docs of `BoxFuture` claimed the opposite.
- **FAQ and book.** Both described a `MessageHandler` trait that does not exist and
  the removed macro `impl_message_handler!`; a type that implements `Message<T>`
  needs no registration. The FAQ described fields of `ActorResult::Failed` that no
  longer exist, and its supervision example (Q17) did not compile. The example now
  also tells a panic from a cancellation. The debugging guide listed a "panic
  recovery" that the runtime does not do.

### Migrating from 0.17.x to 0.18.0

The items are split by whether the compiler reports the affected code. Items in
the second group compile unchanged and behave differently at run time; check
them by searching for the affected calls.

**Reported by the compiler:**

- **Build with Rust 1.85 or newer.** Cargo reports an older compiler before it
  builds the crate. A crate that must support one stays on 0.17.x, and there it
  needs `tokio` 1.53 or older, because `tokio` 1.54 requires Rust 1.85 as well.

- **Add `..` to a pattern that names every field of an `Error` variant** (E0638):

  ```rust
  // Before (0.17.x)
  if let Error::ChannelFull { identity, channel } = &err { /* ... */ }
  // After (0.18.0)
  if let Error::ChannelFull { identity, channel, .. } = &err { /* ... */ }
  ```

  A struct literal of an `Error` variant, typically in a test double, fails with
  E0639. There is no public constructor: obtain the error from the call that
  returns it, or have the test double return its own error type.

- **Compare `operation` and `channel` with the enums `Operation` and `Channel`**,
  or compare the label. A `match` on either enum needs a `_` arm.

  ```rust
  use rsactor::Operation;

  match err {
      // Before (0.17.x)
      // Error::Timeout { operation, .. } if operation == "ask" => { /* ... */ }
      // After (0.18.0)
      Error::Timeout { operation: Operation::Ask, .. } => { /* ... */ }
      // or: Error::Timeout { operation, .. } if operation.as_str() == "ask"
      _ => {}
  }
  ```

- **Add a `_` arm when matching `ActorFailure` or `FailurePhase`:**

  ```rust
  match failure {
      ActorFailure::OnStart { error } => { /* ... */ }
      ActorFailure::OnIdle { actor, error } => { /* ... */ }
      ActorFailure::OnStop { actor, error } => { /* ... */ }
      ActorFailure::OnIdleThenOnStop { actor, error, stop_error } => { /* ... */ }
      _ => { /* a phase added by a later release */ }
  }
  ```

- **Make `rsactor` resolve in the extern prelude** if the macros fail with E0433.
  A crate that reached rsActor only through a facade re-export or a
  `use … as rsactor` alias adds `rsactor` to its own `[dependencies]`. A renamed
  dependency (`actors = { package = "rsactor", … }`) can instead declare, at the
  crate root:

  ```rust
  extern crate actors as rsactor;
  ```

- **Move `#[message_handlers(...)]` arguments onto `#[handler(...)]`, and keep one
  `#[handler]` per method.** 0.17.x used the first `#[handler]`; keep that one to
  keep the behavior.

- **Write the handler receiver as `&mut self`** in place of `mut self` or
  `mut self: <type>`. With by-value `mut self`, which only a `Copy` actor could
  compile, state changes were made on a copy and discarded. They now persist, so
  check that the handler did not depend on that.

- **Remove type and const parameters from `#[handler]` methods.** Write
  `&ActorRef<Self>` in place of `&ActorRef<A>`, and use the concrete type or
  value where the body or the rest of the signature named the parameter. A
  parameter that the impl block declares (`impl<T> MyActor<T>`) is still accepted.

- **Write the third handler parameter as a path ending in `ActorRef`**
  (`&ActorRef<Self>` or `&rsactor::ActorRef<Self>`) if it named an alias through
  a module called `ActorRef` or an associated type of a trait called `ActorRef`.

- **Name a concrete type on a `#[handler]` that returned `impl Trait`** (nightly
  with `#![feature(impl_trait_in_assoc_type)]`). Return the concrete type or a
  boxed trait object, or remove `#[handler]` and implement `Message<_>` by hand.
  If the message or return type is concrete but written with the `impl` keyword,
  as in `pick!(impl Reply)`, declare a type alias for it and use the alias in
  the signature.

- **Remove a handler's `where` predicate that fails with E0275 or E0277 in the
  generated `impl Message<_>`**, such as `where Self: Message<Ping>` on the
  `Ping` handler. A handler that compiled in 0.17.x does not need the
  predicate: the generated impl called the method without declaring it, so the
  impl block's own bounds already satisfy it.

- **Put `#[handler]` on every `#[cfg]` variant of a handler.** With the
  attribute on only one variant, the other configuration now has no
  `Message<_>` impl. 0.17.x rejected the attribute on both variants with E0119.

  ```rust
  #[cfg(feature = "x")]
  #[handler]
  async fn handle_ping(&mut self, _: Ping, _: &ActorRef<Self>) -> u32 { 1 }

  #[cfg(not(feature = "x"))]
  #[handler] // now required here as well
  async fn handle_ping(&mut self, _: Ping, _: &ActorRef<Self>) -> u32 { 2 }
  ```

- **Change a `#[handler]` that returns an enum of your own with an `Err` variant**
  if `#[message_handlers]` fails with E0308. Return `core::result::Result` (a type
  alias for it works with `#[handler(result)]`), or replace the handler's
  attribute with `#[handler(no_log)]`. Keep a single attribute:
  `#[handler(result, no_log)]` is rejected (`result` and `no_log` are mutually
  exclusive), and so is a second `#[handler]` on the same method. `no_log` also
  removes the automatic error log. To keep logging the enum's error, remove
  `#[handler]` from that method, implement `Message<_>` for its message by hand
  and override `on_tell_result`. For E0277 or E0308 on a return type that comes
  from a `$ret:ty` macro fragment, see that item in the second group.

- **Change syntax in a `#[message_handlers]` block that `syn` 3 does not parse**,
  also where a `#[cfg]` disables it. Move a `static` closure to a free function
  or to an impl block without the attribute. Write `const impl Trait for Type`
  in place of `impl const Trait for Type`. Remove the visibility from a nested
  `pub impl Type { … }`. Any other form that fails with an "expected …" error
  can be moved out of the block in the same way.

- **Remove calls to `ActorRef::drop_priority_sender_for_test`** (`test-utils`).
  There is no replacement: a reference can no longer lose one channel while
  keeping the others. A test of `ActorWeak::upgrade` drops every `ActorRef`,
  awaits the `JoinHandle` (the actor task holds a reference of its own until
  `on_start` returns), and asserts that `upgrade()` returns `None`.

- **Remove the code that handles `Error::Runtime`** (E0599). No call returns the
  error any more. If that code handled a panic in the `Drop` of a message, see
  the `blocking_*` item in the second group.

- **Adjust lint attributes that cover generated code.** Except for E0453, these
  are warnings, and errors under `-D warnings`. The `expect`s below are reported
  as `unfulfilled_lint_expectations`.
  - Remove `#![expect(deprecated)]` from a module or crate where only a generated
    impl triggered the lint, for an actor type, handler or impl block that is
    `#[deprecated]` or has `#[allow(deprecated)]`.
  - Under clippy, remove `expect(clippy::unused_async)` where only `#[handler]`
    methods whose body contains no `await` triggered the lint. An `allow` needs no
    change.
  - Under clippy, replace `forbid(clippy::unused_async)` with `deny` if it covers
    such a handler. The macro's `allow` conflicts with `forbid` and fails with
    E0453, also if the handler awaits only inside a macro call such as
    `tokio::join!`. Forbidding the group (`forbid(clippy::pedantic)`) gives the
    `forbidden_lint_groups` warning instead.
  - Under clippy 1.98 or newer, remove
    `#![expect(clippy::unused_async_trait_impl)]` where only `#[derive(Actor)]`
    triggered the lint. It stays fulfilled where a `#[handler]` method awaits
    nothing.
  - Remove a handler's `where` predicate that now triggers a lint on the generated
    impl, or allow the lint on the enclosing module or the crate. Under clippy
    these are the lints that inspect bounds and paths, such as
    `clippy::type_repetition_in_bounds`, `clippy::trait_duplication_in_bounds` and
    `clippy::absolute_paths`; an `allow` on the method or the impl block does not
    silence them. rustc's `deprecated`, for a deprecated trait in the predicate,
    is not reported if the method or the impl block has `#[allow(deprecated)]`.

**Not reported by the compiler:**

- **`Error::Join`'s `{err}` no longer contains the panic message.** Walk the
  `source()` chain, or inspect the `JoinError` directly:

  ```rust
  use std::error::Error as _;

  // Before (0.17.x): the panic text was part of `{err}`
  tracing::error!("actor task failed: {err}");

  // After: append each source
  let mut text = err.to_string();
  let mut cause = err.source();
  while let Some(c) = cause {
      text.push_str(": ");
      text.push_str(&c.to_string());
      cause = c.source();
  }
  tracing::error!("actor task failed: {text}");

  // Or branch on the cause
  if let rsactor::Error::Join { source, .. } = &err {
      if source.is_panic() { /* ... */ }
  }
  ```

- **More lost messages are recorded as dead letters**, each with a `tracing` event
  and an increment of `dead_letter_count()`. A test that asserts an exact count
  must expect them. The counter is process-global, so another test in the same
  binary can add to it. New records are:
  - `DiscardedAtShutdown` for a `tell` queued to an actor whose task is cancelled
    before its first poll, by `JoinHandle::abort()` or by the end of its runtime.
    A current-thread `#[tokio::test]` that returns right after `spawn` and a
    `tell` does this.
  - `DiscardedAtShutdown` for a `tell`, and `ReplyDropped` for an `ask`, that
    raced the actor's shutdown.
  - `DiscardedAtShutdown` for each `tell` queued behind a message that panics in
    its `Drop` at shutdown, and `ActorStopped` for an undelivered message that
    panics in its `Drop`.

- **A `blocking_*` call with a timeout, made outside a multi-thread runtime,
  drops a message that it could not send on the calling thread.** This concerns
  `blocking_tell(msg, Some(_))`, `blocking_ask(msg, Some(_))`,
  `blocking_tell_priority` and `blocking_ask_priority`, called on a thread
  without a runtime or on a `spawn_blocking` thread of a `current_thread`
  runtime. Check the `Drop` of the messages sent there:
  - A panic in it now unwinds through the call; 0.17.x returned
    `Err(Error::Runtime)`. Wrap the call in `std::panic::catch_unwind` if the
    caller has to continue.
  - A `tokio::spawn` in it now panics on a thread without a runtime. In 0.17.x
    the call returned its error and the task never ran. Enter a runtime on the
    calling thread (`Handle::enter`), or spawn through a `Handle` that the
    message holds.
  - A task that it spawns on the caller's `current_thread` runtime now runs, and
    blocking work that it starts no longer delays the call.

  The dead letter and the logs of such a call now carry the caller's span and
  reach a subscriber installed with `tracing::subscriber::with_default`. A test
  that captures logs with such a subscriber now sees them.

- **Shutdown no longer skips cleanup after a panic in the `Drop` of a leftover
  message or an idle stream.** The actor's own `Drop` now runs, every other
  leftover message and idle stream is dropped, and a second such panic no longer
  aborts the process: the `JoinHandle` returns `Err(JoinError)`.

- **A `kill()` followed at once by `stop()`, or by the drop of the last
  `ActorRef`, always ends the actor as killed.** `on_stop` gets
  `killed = true`, the result reports `killed: true`, and priority messages
  still in the queue are discarded (`DiscardedAtShutdown` for a `tell`) instead
  of processed. 0.17.x could see the second signal first and stop gracefully.
  Code that calls both and reads `was_killed()`, or branches on `killed` in
  `on_stop`, must expect `true`.

- **A panic in an actor logs an ERROR record**,
  `Actor <identity> task is ending during a panic unwind; queued messages are discarded`.
  A panicking thread that drops a current-thread runtime, as a failing
  `#[tokio::test]` does, emits one for every live actor on it. Under
  `panic = "abort"` there is none. A test that asserts that no ERROR event was
  logged, or an alert on ERROR counts, must expect these records.

- **A `#[handler]` whose `Result` return type comes from a `macro_rules!`
  `$ret:ty` fragment, or is written in parentheses, now logs its `Err` on
  `tell`** as an ERROR record, like every other handler that returns `Result`. To
  keep it silent, mark the handler `#[handler(no_log)]`.

  The log requires the error type to implement `Display`. If it does not, the
  handler now fails to compile with E0277; implement `Display` or use
  `#[handler(no_log)]`. The same handler fails with E0308 if the type only has
  the name `Result`: a struct or enum of that name, or an associated type such as
  `<Q as Query>::Result`. Mark it `#[handler(no_log)]`.

- **The process-wide default capacity is read at spawn.** A `SpawnOptions`
  built before `set_default_mailbox_capacity` now picks up the new default. Pin
  the capacity on the options to keep the previous result:

  ```rust
  let opts = SpawnOptions::new().with_priority();
  rsactor::set_default_mailbox_capacity(1024)?;
  // 0.17.x: this spawn used the default in effect at `SpawnOptions::new()`
  // now:    it uses 1024
  let (actor_ref, handle) = rsactor::spawn_with_options::<MyActor>(args, opts);

  // To keep the old capacity for this spawn
  let opts = SpawnOptions::new().with_priority().mailbox_capacity(32);
  ```

- **`set_default_mailbox_capacity` rejects capacities above
  `tokio::sync::Semaphore::MAX_PERMITS`** with `Error::MailboxCapacity`. 0.17.x
  returned `Ok(())` and panicked at the first spawn that used that default, so a
  program that passed a capacity to every spawn ran without error and now gets
  `Err` from the setter. Pass a value within the bound.
  `SpawnOptions::mailbox_capacity` and `with_idle_capacity` panic for the same
  values at the builder call instead of at spawn.

- **With `deadlock-detection`, two more kinds of deadlock panic.** They used to
  hang, or to end in `Error::Timeout`:
  - `on_start`, `on_idle` or `on_stop` is a plain `fn` that returns a future, and
    before it returns, it closes a cycle with `blocking_ask` or calls
    `blocking_tell(msg, None)` on the actor's own full mailbox. Send from a
    spawned task that the hook does not wait for.
  - A `blocking_ask(msg, None)` made in `block_in_place`, with a `current_thread`
    runtime entered, closes a cycle.

- **An actor with an always-ready idle stream now yields after every 256 idle
  events.** Other tasks on the same worker thread run at that point; 0.17.x ran
  `on_idle` without a break for as long as the stream was ready. An `on_idle` that
  awaits something pending already yielded there.

- **A width or precision in the format of a `FailurePhase` now applies.**
  `format!("{:>10}", FailurePhase::OnStart)` returned `"OnStart"` and now returns
  `"   OnStart"`. A precision truncates; use `as_str()` for the full label.

- **Log filters and text comparisons may need an update.** The record "dropped N
  idle subscription(s) queued at shutdown" has the target `rsactor::mailbox` (was
  `rsactor::actor`); add that target to the filter, or filter on `rsactor`. The
  `Display` text of the `Error::Send` from `subscribe_idle` changed too (see
  Changed); match on the variant instead.

- **With `metrics`, `last_activity` is `Some(UNIX_EPOCH)` instead of `None`**
  for an actor whose work completed while the wall clock read before
  `UNIX_EPOCH` + 1 ms. `None` now means only that no message or idle event has
  completed. This applies to `ActorRef::last_activity()` and
  `MetricsSnapshot::last_activity`.

## [0.17.0] - 2026-06-15

A correctness and API-hardening pass over the runtime, driven by a
multi-perspective source review and a dedicated concurrency audit of the
termination paths (each finding empirically reproduced before fixing). The
headline breaking change reworks `ActorResult::Failed` into a phase-specific
`ActorFailure` payload that makes the old doc-only invariants unrepresentable;
the rest tightens the `Error` API, the `blocking_*` execution paths, deadlock
detection, shutdown accounting, and metrics consistency. Most call sites are
mechanical to update — the compiler points at each one. See
[Migrating from 0.16.x to 0.17.0](#migrating-from-016x-to-0170).

### ⚠️ BREAKING CHANGES

- **`ActorResult::Failed` now carries a phase-specific `ActorFailure<T>`
  payload.** The variant changed from
  `Failed { error, phase, secondary_error, .. }` to
  `Failed { failure: ActorFailure<T>, killed }`. `ActorFailure<T>` has one
  variant per phase (`OnStart` / `OnIdle` / `OnStop` / `OnIdleThenOnStop`), each
  carrying exactly the data valid for that phase — only `OnStart` lacks a
  recovered actor, and only `OnIdleThenOnStop` carries the `on_stop` cleanup
  `stop_error`. The invariants that were previously documentation-only
  ("`actor` is `None` only for `OnStart`", "`secondary_error` only for
  `OnIdleThenOnStop`") are now enforced by the type system. The `ActorResult`
  accessors are preserved (`error()` / `into_error()`, `actor()` /
  `into_actor()`, `secondary_error()` / `into_secondary_error()`), and a
  `phase()` accessor was added.
- **`ActorResult::to_result()` renamed to `into_result()`** (per C-CONV, since it
  consumes `self`); its lossiness is now documented.
- **`Actor::Error` now requires `Display`** in addition to `Debug`
  (`Send + Display + Debug`). This guarantees lifecycle failures surfaced through
  `ActorResult` render as human-readable messages. `std::error::Error` is
  intentionally *not* required, so `type Error = String` still works.
- **`ActorRef::subscribe_idle` now returns `Result<(), IdleSubscribeError<T>>`**
  (was `Result<()>`). On rejection the error hands the rejected stream back
  (`take_stream` / `into_parts`), so a retryable `ChannelFull` failure can reuse
  the stream instead of dropping it. `IdleSubscribeError<T>` implements
  `std::error::Error` and `From<IdleSubscribeError<T>> for Error`.
- **`Error` now derives `Clone`.** To make this possible, `Error::Join.source`
  changed from `tokio::task::JoinError` to `Arc<tokio::task::JoinError>`
  (`JoinError` is not `Clone`). Deref still exposes `is_panic()` / `is_cancelled()`.
- **`Error::Runtime` gains a `source` field**, and `blocking_*` failures to build
  or run their temporary Tokio runtime now return `Error::Runtime` (carrying the
  underlying `std::io::Error` via `source()`) instead of the semantically-wrong
  `Error::Send`.
- **Several `Error` fields changed from `String` to `&'static str`** (every
  emitter was already a fixed literal — no allocation on these failure paths):
  `Error::Timeout.operation`, `Error::Downcast.expected_type`,
  `Error::MailboxCapacity.message`, and `Error::Send.details` /
  `Error::Receive.details`.
- **`ActorRef::tell_blocking` / `ask_blocking` removed** (deprecated since
  0.10.0). Use `blocking_tell` / `blocking_ask`. Note the old methods silently
  ignored their `timeout` argument; the replacements honor `Option<Duration>`.
- **`ActorResult::is_stop_failed()` now also returns `true` for
  `OnIdleThenOnStop`**, mirroring `is_runtime_failed()`'s treatment of the
  composite phase.

### Added

- `ActorRef::wait_stopped()` and `ActorControl::wait_stopped()` — resolve once
  the actor has *fully* stopped, complementing `stop()`, whose future only
  guarantees the stop signal was enqueued.
- `ActorFailure<T>` — the phase-specific failure payload (see breaking changes),
  with `phase()`, `error()` / `into_error()`, `actor()` / `into_actor()`, and
  `stop_error()` / `into_stop_error()` accessors. `ActorResult::phase()` returns
  the failure phase (or `None` when completed).
- `ActorWeak::metrics()` — post-mortem metrics access after the actor has stopped.
- `SpawnOptions::with_idle_capacity(n)` — configure the bounded idle-subscribe
  buffer (default `IDLE_SUBSCRIBE_CHANNEL_CAPACITY` = 32).
- `IdleSubscribeError<T>` — returned by `subscribe_idle`, carrying the rejected
  stream back for a retry.
- The `metrics` feature now counts `on_idle` events.

### Changed

- `ActorRef::downgrade` is now an inherent `&self` method, so calls no longer hit
  `E0034` ambiguity when `TellHandler` / `AskHandler` / `ActorControl` are in
  scope.
- `reset_dead_letter_count()` (the `test-utils` counter) now atomically swaps and
  returns the prior count, closing the read-then-store race some tests worked
  around.
- `Debug` for the handler / control trait objects moved from `Box<dyn T>` to
  `dyn T`, so `&dyn` and `Arc<dyn>` are `Debug` for free (and a future coherence
  clash with std's `Box` blanket impl is avoided). `Box<dyn T>: Debug` still
  holds.
- `ActorWeak::is_alive` / `upgrade` now detect a fully stopped actor via channel
  closure (so they report liveness accurately post-shutdown).
- All logging is un-gated from the `tracing` feature, per the documented
  semantics (the feature only controls `#[tracing::instrument]` spans):
  error / warn paths in send / ask / subscribe are now always compiled. The
  per-reply "sent successfully" event on the hot path was removed.
- Deadlock-detection internals moved to a dedicated `deadlock` module (gated by
  the `deadlock-detection` feature); no public API change.
- Metrics accumulate processing time with a plain atomic `fetch_add` instead of a
  `fetch_update` CAS loop (the total wraps only after ~584 years).
- Dead-letter and `Error::Timeout` operation labels are unified with the public
  API actually invoked (e.g. `blocking_tell` no longer mislabels its records as
  `tell`).
- Removed redundant `+ 'static` bounds on `T: Actor` crate-wide.

### Fixed

#### Deadlock detection (`deadlock-detection` feature)

- **`ask_priority` and concurrent asks are now tracked.** Priority asks register
  a wait-for edge (a cycle through the priority channel previously went
  undetected and only resolved by timeout), and the wait-for graph is now a
  per-caller multiset, so two concurrent asks from one handler
  (`tokio::join!(a.ask(..), b.ask(..))`) no longer clobber each other's edges.
- **No more false-positive cycle panics from the reply window.** Wait-for edges
  are removed at reply-send time (via an `AskEdgeToken` the runtime drops right
  after the reply goes out) and ask edges are claimed-and-removed under the graph
  lock, closing the stale-edge window between a callee replying and the caller's
  ask future resuming. The caller-side guard remains as the
  cancellation / timeout backstop, made idempotent against the multiset graph.
- **`blocking_ask` cycles are detected immediately** instead of hanging until
  timeout: the current-actor context now propagates into the blocking slow path's
  dedicated thread / runtime.
- **Self-send deadlock detection.** A no-timeout `tell` / `stop` / `blocking_tell`
  to the actor's *own* full mailbox from inside one of its own handlers is a
  guaranteed, `kill()`-proof hang (the mailbox's only consumer is the loop parked
  awaiting that very handler). These now panic, matching the feature's
  panic-on-detection contract. `tell_with_timeout` is exempt — its bounded wait
  resolves as a recoverable `Error::Timeout`.

#### `blocking_*` execution paths

- `blocking_tell` / `blocking_ask(msg, None)` no longer panic with "Cannot block
  the current thread from within a runtime" when called from inside an async
  context — they route through the dedicated-thread slow path, with a `try_send`
  fast path for the common non-full case.
- Restored Tokio's genuine "cannot block" panic for the unsupported case (calling
  a blocking API on a `current_thread` runtime) instead of silently deadlocking.
- The dedicated worker thread is spawned via `thread::Builder` (named); a spawn
  failure now maps to `Error::Runtime` instead of panicking, and join panic
  payloads are preserved in the error details.

#### Shutdown accounting & observability

- **Discarded messages are now recorded.** Every lifecycle exit drains the
  regular and priority mailboxes and records a `DiscardedAtShutdown` dead letter
  for each accepted-but-unprocessed `tell` envelope. Previously these vanished
  silently — the sender had already seen `Ok` and no record existed anywhere,
  contradicting the dead-letter module's "all failed deliveries are logged"
  contract. `ask` envelopes are skipped (dropping their reply channel already
  produces a caller-side `ReplyDropped` record; counting them here would
  double-count). The drain runs from a drop guard, so handler panics and task
  aborts still record.
- **Graceful-stop priority drain uses `recv()`** (bounded by a quiet period)
  instead of `try_recv`, so `tell_priority` messages from permits acquired just
  before `close()` are no longer silently dropped (a Tokio lost-wakeup edge).
- **Idle-subscribe shutdown window closed.** The subscribe channel now closes the
  moment the actor commits to stopping, so a racing `subscribe_idle` fails fast
  with `Error::Send` instead of returning `Ok` for a stream that would be
  silently discarded.
- **`kill()` during a graceful stop.** First-signal-wins semantics are kept (a
  `kill()` arriving after the actor dequeued a `stop` signal is not observed),
  but the misleading "Kill signal sent successfully" log no longer implies the
  kill took effect.

#### Metrics

- A message whose handler panicked is no longer counted (`message_count` is
  documented as *successfully processed* messages). Processing is now recorded
  explicitly after the handler returns, rather than via an RAII guard that also
  fired when the task was aborted mid-handler — which had counted a cancelled
  message as processed and polluted max / last-activity.
- Uptime is measured from `on_start` completion via `mark_started()`, matching
  the documented contract.
- `snapshot()` and the average accessors clamp each average to its corresponding
  maximum, fixing transient `avg > max` readings caused by reading two
  separately-updated `Relaxed` atomics during a concurrent record.

### Migrating from 0.16.x to 0.17.0

Most of these are mechanical; the compiler flags each affected call site.

- **`ActorResult::Failed` is now an `ActorFailure<T>` payload (the main change).**
  If you used the accessors, nothing changes. If you matched the struct fields
  directly, switch to matching `failure`:

  ```rust
  // Before (0.16.x)
  match result {
      ActorResult::Failed { error, phase, secondary_error, killed } => { /* ... */ }
      ActorResult::Completed { actor, killed } => { /* ... */ }
  }

  // After (0.17.0) — match the phase-specific ActorFailure, or use accessors
  match result {
      ActorResult::Failed { failure, killed } => match failure {
          ActorFailure::OnStart { error } => { /* no actor here */ }
          ActorFailure::OnIdle { actor, error } => { /* ... */ }
          ActorFailure::OnStop { actor, error } => { /* ... */ }
          ActorFailure::OnIdleThenOnStop { actor, error, stop_error } => { /* ... */ }
      },
      ActorResult::Completed { actor, killed } => { /* ... */ }
  }

  // Or stay accessor-based (unchanged):
  if let Some(err) = result.error() { /* primary error */ }
  let secondary = result.secondary_error(); // on_stop cleanup error, if any
  ```

- **`to_result()` → `into_result()`:**

  ```rust
  let actor = result.to_result()?;   // before
  let actor = result.into_result()?; // after
  ```

- **`Actor::Error` must implement `Display`.** Built-in choices (`String`,
  `anyhow::Error`, most `thiserror` enums) already do. For a hand-rolled error
  type, add an `impl std::fmt::Display`.

- **`subscribe_idle` returns `IdleSubscribeError<T>`.** If your `on_start` uses
  `anyhow::Error` (or any error with a blanket `From<std::error::Error>`), `?`
  still works. Otherwise convert explicitly and, if you want to retry, recover
  the stream:

  ```rust
  // Convert to rsactor::Error (or your own) and propagate:
  actor_ref.subscribe_idle(stream).map_err(|e| e.error)?;

  // Or recover the rejected stream on a retryable ChannelFull:
  if let Err(e) = actor_ref.subscribe_idle(stream) {
      if let (Error::ChannelFull { .. }, Some(stream)) = e.into_parts() {
          // retry later with `stream`
      }
  }
  ```

- **`tell_blocking` / `ask_blocking` → `blocking_tell` / `blocking_ask`:**

  ```rust
  actor_ref.tell_blocking(msg, timeout);            // removed
  actor_ref.blocking_tell(msg, Some(timeout));      // replacement (honors the timeout)
  actor_ref.blocking_tell(msg, None);               // no timeout
  ```

- **`Error` matching:** the `&'static str` field changes are source-compatible
  for read-only matches; only code that *assigned a `String`* into those fields
  (uncommon — these are framework-emitted) needs updating. `Error` remains
  `#[non_exhaustive]`, so keep a `_` arm. `Error::Runtime` gained a `source`
  field — exhaustive struct patterns on it need `..`.

## [0.16.0] - 2026-06-06

This release reworks the actor idle / periodic-work model, makes the lifecycle
control APIs (`stop` / `kill`) infallible, and hardens error reporting. Most
call sites are mechanical to update — the compiler points at each one. See
[Migrating from 0.15.x to 0.16.0](#migrating-from-015x-to-0160).

### ⚠️ BREAKING CHANGES

- **`Actor::on_run` is removed and replaced by a stream-based `Actor::on_idle`.**
  The old `on_run` future was rebuilt inside the runtime's `select!` on every
  iteration, so any timer or await state created inside it (e.g.
  `tokio::time::sleep`) was dropped whenever a competing branch (message
  arrival, priority signal) won — a 1-second sleep racing sub-second message
  traffic would never fire. The new model is a subscription: register `Stream`s
  of events via `ActorRef::subscribe_idle` and react to each yielded event in
  `on_idle(&mut self, event, actor_weak)`. Stream state (interval schedules,
  channel buffers) lives in the runtime and survives `select!` cancellation, so
  periodic work fires reliably even under message pressure, and subscriptions
  can be added dynamically from message handlers — not only `on_start`.
  - New **required** associated type `Actor::IdleEvent: Send + 'static`.
    `#[derive(Actor)]` auto-fills it as `()`; manual `Actor` impls must add it.
  - `FailurePhase::OnRun` → `OnIdle`, `FailurePhase::OnRunThenOnStop` →
    `OnIdleThenOnStop`.

- **The idle-event channel is now opt-in.** `on_idle` / `subscribe_idle`
  require the actor to be spawned with
  `spawn_with_options(args, SpawnOptions::new().with_idle())`. The channel is
  off by default so that actors which never use idle events no longer pay for
  an always-active branch in the runtime's `select!` loop on every message.

  Same-binary A/B (idle on vs off, all else equal): `tell` throughput +29%
  (4.57 → 5.90 M msg/s), `tell` latency −27% (238 ns → 174 ns). `ask` is
  unaffected (dominated by two context switches).

- **`ActorRef::stop()` and `ActorRef::kill()` no longer return `Result<()>`.**
  Both are idempotent, so the "always `Ok`" return type was misleading.
  `stop()` now returns `()` (still `async`) and `kill()` returns `()`. The same
  applies to `ActorControl::stop` (now `BoxFuture<'_, ()>`) and
  `ActorControl::kill` (now `()`). Drop any `?`, `.unwrap()`, `.expect(...)`,
  or `let _ =` at call sites.

- **`Error` is now `#[non_exhaustive]`** and gains an
  `Error::ChannelFull { identity, channel }` variant. `subscribe_idle` emits it
  on bounded-buffer saturation (previously an `Error::Send` distinguishable only
  by substring). `Error::is_retryable()` now returns `true` for `ChannelFull` in
  addition to `Timeout`. Exhaustive `match` on `Error` must add a wildcard arm.

- **`ActorResult::Failed` gains a `secondary_error: Option<T::Error>` field.**
  It is populated for `FailurePhase::OnIdleThenOnStop` with the `on_stop`
  cleanup error, closing a gap where a dual failure (an `on_idle` error followed
  by an `on_stop` error) could not be recovered programmatically. New accessors
  `ActorResult::secondary_error()` and `into_secondary_error()`. Exhaustive
  `ActorResult::Failed { .. }` patterns must add the new field or `..`.

- **`error_count` is removed** from `MetricsCollector` (`error_count`,
  `record_error`), `MetricsSnapshot` (`error_count`), and `ActorRef`
  (`error_count()`) — no writer for it ever existed in the framework code.

### Added

- `Actor::on_idle(&mut self, event, actor_weak)` and the required associated
  type `Actor::IdleEvent` — react to events yielded by subscribed idle streams.
- `ActorRef::subscribe_idle(stream)` — register a `Stream` of `IdleEvent`s for
  the actor's idle loop. Synchronous and `try_send`-based so subscribing from
  `on_start` cannot deadlock the runtime; can also be called from message
  handlers to attach sources dynamically.
- `SpawnOptions::with_idle()` — enables the idle-event channel for the spawned
  actor (mirrors `with_priority()`).
- `ActorRef::has_idle_channel()` — reports whether the idle channel is enabled.
- `Error::IdleChannelNotEnabled` — returned by `subscribe_idle` when the actor
  was spawned without `with_idle()`. A configuration error; **not** recorded as
  a dead letter.
- `Error::ChannelFull { identity, channel }` — bounded-buffer saturation
  (currently emitted by `subscribe_idle`). Retryable.
- `ActorResult::secondary_error()` / `ActorResult::into_secondary_error()` —
  recover the `on_stop` cleanup error after an `OnIdleThenOnStop` failure.
- `Identity` now derives `Hash`, so it can be used directly as a `HashMap` key.

### Changed

- **Faster `blocking_*` APIs from `async fn` contexts.** When called on a
  multi-thread Tokio runtime (e.g. from an `async fn → sync fn → blocking_*`
  bridge or from `spawn_blocking`), `blocking_tell`, `blocking_ask`,
  `blocking_tell_priority`, and `blocking_ask_priority` now reuse the
  caller's runtime via `tokio::task::block_in_place` +
  `Handle::block_on` instead of spawning a fresh thread and runtime. Cost
  drops from ~tens of μs to sub-μs on the most common call shape.
- **`try_send` fast path for `tell` variants on the fallback.** When no
  Tokio runtime is active (or it is `current_thread`) and the mailbox /
  priority slot has room, `blocking_tell` with a timeout and
  `blocking_tell_priority` now complete without spawning a thread or
  building a runtime. `ask` variants still take the slow path because a
  sync `recv_timeout` for the reply channel is unavailable.
- Mailbox-closed dead-letter records emitted by `blocking_tell` with a
  timeout now use the operation label `"blocking_tell"` (previously
  `"tell"` when the slow path delegated through the async `tell`). The
  timeout case and the no-timeout case were already labeled
  `"blocking_tell"`; this aligns the remaining edge case.
- `ActorWeak::upgrade` / `ActorWeak::is_alive` now treat the idle-subscribe and
  priority channels as **secondary**: only the mailbox and terminate channels
  are required for an upgrade to succeed (previously idle-subscribe was also
  required).

### Removed

- `Actor::on_run` — replaced by `Actor::on_idle` (see breaking changes).
- `MetricsCollector::error_count` / `MetricsCollector::record_error`,
  `MetricsSnapshot::error_count`, and `ActorRef::error_count()`.

### Fixed

- A dropped `ask` reply (the caller timed out, was cancelled, or a hedged
  request lost the race) was logged unconditionally at `error!`, even though it
  is a normal caller-driven outcome already recorded as a dead letter on the
  caller side. Downgraded to `debug!` so routine timeouts and cancellations no
  longer flood error-level monitoring.
- Handler errors were routed to `eprintln!` or `tracing::error!` depending on
  the `tracing` *feature*, which only gates instrumentation spans and is
  unrelated to whether a subscriber exists — so errors could hit stderr even
  with a subscriber configured, or be dropped silently without one. They now
  always route through `tracing::error!`, consistent with dead-letter logging.

### Migrating from 0.15.x to 0.16.0

Most of these are mechanical; the compiler flags each affected call site.

- **`on_run` → `on_idle` (the main change).** Move periodic logic out of
  `on_run` into a `Stream` subscribed from `on_start`, and react to its events
  in `on_idle`:

  ```rust
  // Before (0.15.x): periodic work driven by on_run
  impl Actor for MyActor {
      type Args = ();
      type Error = anyhow::Error;

      async fn on_start(_: (), _: &ActorRef<Self>) -> Result<Self, Self::Error> {
          Ok(MyActor { interval: tokio::time::interval(Duration::from_secs(1)) })
      }

      // Returned `bool` controlled whether on_run was called again.
      async fn on_run(&mut self, _: &ActorWeak<Self>) -> Result<bool, Self::Error> {
          self.interval.tick().await;
          self.do_periodic_work();
          Ok(true)
      }
  }

  // After (0.16.0): subscribe a stream, react in on_idle
  use tokio_stream::{wrappers::IntervalStream, StreamExt};

  struct Tick; // your IdleEvent type

  impl Actor for MyActor {
      type Args = ();
      type Error = anyhow::Error;
      type IdleEvent = Tick; // NEW: required associated type

      async fn on_start(_: (), actor_ref: &ActorRef<Self>) -> Result<Self, Self::Error> {
          actor_ref.subscribe_idle(
              IntervalStream::new(tokio::time::interval(Duration::from_secs(1)))
                  .map(|_| Tick),
          )?;
          Ok(MyActor { /* ... */ })
      }

      async fn on_idle(&mut self, _: Tick, _: &ActorWeak<Self>) -> Result<(), Self::Error> {
          self.do_periodic_work();
          Ok(())
      }
  }
  ```

  Actors that don't do periodic work need no `on_idle`; just set
  `type IdleEvent = ();` (or use `#[derive(Actor)]`, which fills it in).

- **Enable the idle channel at spawn time** if you use `on_idle` /
  `subscribe_idle`:

  ```rust
  // Before (0.15.x): idle was always available
  let (actor_ref, join) = spawn::<MyActor>(args);

  // After (0.16.0): opt in explicitly
  use rsactor::{spawn_with_options, SpawnOptions};
  let (actor_ref, join) =
      spawn_with_options::<MyActor>(args, SpawnOptions::new().with_idle());
  ```

  `spawn_with_mailbox_capacity(args, n)` becomes
  `spawn_with_options(args, SpawnOptions::new().mailbox_capacity(n).with_idle())`.

  Without `with_idle()`, `subscribe_idle` returns `Error::IdleChannelNotEnabled`
  (a configuration error, not a dead letter) and `on_idle` is never driven.
  Propagating that error with `?` in `on_start` makes the actor fail to start
  with a clear message instead of silently no-op'ing; guard proactively with
  `ActorRef::has_idle_channel()` if needed.

- **`stop()` / `kill()` are now infallible.** Remove `?` / `.unwrap()` /
  `.expect(...)` / `let _ =`:

  ```rust
  // Before
  actor_ref.stop().await?;
  actor_ref.kill()?;

  // After
  actor_ref.stop().await;
  actor_ref.kill();
  ```

- **`Error` is `#[non_exhaustive]`.** Add a wildcard arm to any exhaustive
  `match` on `Error`, and note `is_retryable()` now also covers `ChannelFull`.

- **`ActorResult::Failed` has a new field.** Exhaustive patterns must account
  for `secondary_error`:

  ```rust
  // Before
  ActorResult::Failed { error, phase } => { /* ... */ }

  // After — add `..`, or bind the new field
  ActorResult::Failed { error, phase, .. } => { /* ... */ }
  ```

- **`FailurePhase` variants renamed:** `OnRun` → `OnIdle`,
  `OnRunThenOnStop` → `OnIdleThenOnStop`.

- **`error_count` removed.** It never had a writer, so it always read `0`;
  remove any reads of `MetricsSnapshot::error_count` /
  `ActorRef::error_count()`.

- **`ActorWeak` upgrade semantics:** the idle-subscribe and priority channels
  are now *secondary* — `ActorWeak::upgrade` / `is_alive` succeed based on the
  mailbox + terminate channels alone. This only matters if you relied on a
  dropped idle-subscribe sender causing `upgrade()` to fail (it no longer does;
  in practice all `ActorRef` clones carried one of each, so counts moved in
  lockstep anyway).

## [0.15.0] - 2026-05-03

### Added

- **Priority channel** (opt-in, off by default): a second mpsc channel of fixed
  capacity 1 that is polled with higher priority than the regular mailbox
  but lower priority than the `kill()` (terminate) signal. Designed for
  short, infrequent control-plane messages such as health checks and
  pause/resume signals.
  - `SpawnOptions` builder + `spawn_with_options()` entry point.
    `SpawnOptions::new().with_priority()` enables the priority channel.
  - `ActorRef::tell_priority(msg, timeout)` /
    `ActorRef::ask_priority(msg, timeout)` and their
    `blocking_tell_priority` / `blocking_ask_priority` counterparts.
    `Duration` is mandatory — the priority slot has capacity 1, so a wedged
    actor would otherwise block the sender indefinitely.
  - `ActorRef::has_priority_channel()` to detect whether the channel was
    enabled at spawn time.
  - `Error::PriorityChannelNotEnabled` returned when priority APIs are
    called on an actor spawned without `with_priority()`. This is a
    configuration error and is **not** recorded as a dead letter.
  - `stop()` drains the priority queue before invoking `on_stop` (close-then-
    drain), so a priority message sent immediately before `stop()` is not
    lost. `kill()` does not drain.
  - `metrics` feature now tracks priority messages separately:
    `priority_message_count`, `avg_priority_processing_time`,
    `max_priority_processing_time` are exposed both on `MetricsSnapshot`
    and as `ActorRef` accessors. The regular `message_count` no longer
    includes priority messages.
  - **Note on starvation:** the priority branch wins biased select against
    the regular mailbox, so sustained priority traffic can starve regular
    handlers. Reserve the priority channel for short, infrequent signals —
    the `metrics` feature exposes both counters so abuse is detectable.
  - New example: `examples/priority_signal.rs` (health check + pause/resume).

## [0.12.0] - 2025-01-18

### ⚠️ BREAKING CHANGES

- **Logging Unification**: `tracing` is now a required dependency
  - Previously: `log` was required, `tracing` was optional via feature flag
  - Now: `tracing` is always included for core logging
  - The `tracing` feature flag now controls **instrumentation only** (spans, `#[instrument]`), not the logging system itself

### Added

- `Error::is_retryable()` - Check if an error can be retried (only `Timeout` errors are retryable)
- `Error::debugging_tips()` - Get actionable debugging tips for all error types
- `DeadLetterReason` enum - Categorize why messages couldn't be delivered:
  - `ActorStopped` - Actor's mailbox channel was closed
  - `Timeout` - Send or ask operation exceeded its timeout
  - `ReplyDropped` - Reply channel was dropped before response
- Dead letter tracking with structured `tracing::warn!` logging for all failed message deliveries
- `test-utils` feature with `dead_letter_count()` and `reset_dead_letter_count()` for testing
- `metrics` feature for actor performance monitoring:
  - `MetricsSnapshot` - Comprehensive metrics data structure
  - Per-actor metrics: message count, processing times, error count, uptime
  - Accessible via `ActorRef::metrics()` and convenience methods

### Changed

- Replaced `log` crate with `tracing` for all internal logging
- `tracing` feature now only controls `#[tracing::instrument]` attributes
- **Documentation updates**:
  - Updated all version references from 0.9/0.11 to 0.12
  - Fixed deprecated `ask_blocking`/`tell_blocking` references to use `blocking_ask`/`blocking_tell`
  - Corrected blocking API signatures with `Option<Duration>` timeout parameter

### Removed

- `log` crate dependency
- Premature v0.12 migration guide from debugging_guide.md (now current version)

### Deprecated

- `ask_blocking` and `tell_blocking` methods (since v0.10.0) - Use `blocking_ask` and `blocking_tell` instead

### Migration Guide

#### Blocking API Changes

```rust
// Old (deprecated)
actor_ref.ask_blocking(msg, timeout);
actor_ref.tell_blocking(msg, timeout);

// New (recommended)
actor_ref.blocking_ask(msg, None);              // No timeout
actor_ref.blocking_ask(msg, Some(timeout));     // With timeout
actor_ref.blocking_tell(msg, None);             // No timeout
actor_ref.blocking_tell(msg, Some(timeout));    // With timeout
```

#### If you were using default features (no `tracing`)

Add `tracing-subscriber` to see logs:

```rust
fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    // Your actor code
}
```

#### If you were using `env_logger`

Option A: Use `tracing-log` bridge:
```toml
[dependencies]
tracing-log = "0.2"
```

```rust
fn main() {
    tracing_log::LogTracer::init().expect("Failed to set logger");
    env_logger::init();
    // Your actor code
}
```

Option B: Switch to `tracing-subscriber` (recommended):
```toml
[dependencies]
tracing-subscriber = { version = "0.3", features = ["env-filter"] }
```

## [0.9.0] - 2025-06-28

### Added
- `#[message_handlers]` attribute macro with `#[handler]` method attributes for simplified message handling
- **Tracing Support**: Optional `tracing` feature for comprehensive actor observability
  - Full lifecycle tracing for actor events (start, stop, termination scenarios)
  - Message sending and handling with detailed timing information
  - Reply processing and error handling tracing
  - Performance metrics including message processing duration
  - Clear distinction between different termination scenarios (kill, graceful stop, reference drop)
- New examples: `tracing_demo.rs`, `weak_reference_demo.rs`, `kill_demo.rs` demonstrating tracing capabilities
- Comprehensive migration guide for moving from `impl_message_handler!` to the new macro approach
- Better documentation showcasing the recommended patterns

### Deprecated
- `impl_message_handler!` macro - Use `#[message_handlers]` with `#[handler]` attributes instead
- `__impl_message_handler_body!` internal helper macro
- Manual `Message<T>` trait implementations when using the new macro approach

### Changed
- Documentation now prioritizes the `#[message_handlers]` approach as the recommended method
- Updated examples to demonstrate the new macro patterns
- Added migration timeline: deprecated macros will be removed in version 1.0

### Migration Guide
To migrate from the deprecated approach:

**Before:**
```rust
impl Message<MyMessage> for MyActor {
    type Reply = String;
    async fn handle(&mut self, msg: MyMessage, actor_ref: &ActorRef<Self>) -> Self::Reply {
        "response".to_string()
    }
}

impl_message_handler!(MyActor, [MyMessage]);
```

**After:**
```rust
#[message_handlers]
impl MyActor {
    #[handler]
    async fn handle_my_message(&mut self, msg: MyMessage, actor_ref: &ActorRef<Self>) -> String {
        "response".to_string()
    }
}
```

### Breaking Changes
None in this release. The deprecated macros continue to work but will emit deprecation warnings.

### Note
The deprecated `impl_message_handler!` macro will be removed in version 1.0. Please migrate to the new `#[message_handlers]` approach.
