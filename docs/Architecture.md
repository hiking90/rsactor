# rsActor Architecture

This document outlines the architecture of `rsActor`, a lightweight, Tokio-based actor framework in Rust focused on providing a simple and efficient actor model for local, in-process systems. It details key processes such as actor creation, message passing, and termination, with PlantUML sequence diagrams illustrating these processes.

## 1. Actor Creation and Spawning Process

This section describes the sequence of events when a user defines an actor and spawns it using `rsactor::spawn`.

**Key Components:**
*   **User Code:** Defines the actor struct, its initialization arguments (`Actor::Args`), and its behavior (implementing `Actor` and `Message<M>` traits).
*   **`spawn(args: Actor::Args)` function:** The entry point for creating and starting an actor. It takes the initialization arguments.
*   **`ActorRef<T>`:** A typed handle to the actor, used for sending messages and control signals with compile-time type safety.
*   **`ActorWeak<T>`:** A weak reference to the actor that doesn't prevent the actor from being terminated.
*   **`run_actor_lifecycle` function:** Manages the actor's complete lifecycle including initialization, message processing, and termination.
*   **Tokio Channels:** `mpsc::channel` for the actor's mailbox and a dedicated `mpsc::channel` for termination signals. `SpawnOptions::with_priority()` and `SpawnOptions::with_idle()` each add one more, for priority messages and for idle subscriptions.
*   **Tokio Task:** The actor runs within its own asynchronous Tokio task.

**Diagram:**

![Actor Creation and Spawning](./Actor%20Creation%20and%20Spawning.png)

**Description:**
1.  The user defines their actor structure, its `Args` type, and implements the necessary `Actor` and `Message<M>` traits using either the macros (`#[derive(Actor)]`, `#[message_handlers]`) or manual implementation.
2.  The user calls `rsactor::spawn(args)`, passing the initialization arguments for the actor.
3.  The `spawn()` function:
    a.  Generates a unique ID for the actor using atomic operations.
    b.  Creates two Tokio MPSC channels: one for regular messages (the mailbox) and another dedicated channel for termination signals. The termination channel has a buffer of 1. Because it is separate from the mailbox, a kill signal can be delivered even if the mailbox is full.
    c.  Instantiates an `ActorRef<T>`: one reference-counted allocation holding the actor's ID and the sender ends of the channels. Every clone of the `ActorRef` shares that allocation, and an `ActorWeak<T>` holds a weak pointer to it. The channels carry no actor type, so the channel code is not compiled again for each actor type; on `ActorRef<T>` and `ActorWeak<T>`, `T` is only a type-level marker.
    d.  Calls `tokio::spawn` to run the `run_actor_lifecycle` function in a new asynchronous task, passing the actor arguments, `ActorRef`, and receiver ends of the channels.
    e.  Returns the `ActorRef<T>` and a `tokio::task::JoinHandle<ActorResult<A>>` to the user. The `JoinHandle` can be used to await the actor's termination and retrieve the `ActorResult`.
4.  Inside the spawned Tokio task, `run_actor_lifecycle` begins execution:
    a.  It first calls the actor's `A::on_start(args, &actor_ref)` lifecycle hook, passing the user-provided `args` and a reference to the `ActorRef`. This method is responsible for creating and returning the actor instance (`Ok(Self)`).
    b.  If `on_start()` returns `Ok(actor_instance)`, this instance is stored. The runtime then enters the main processing loop using a `biased` `tokio::select!` that polls, in this order:
        - Termination signals
        - Priority messages (only when the priority channel is enabled with `SpawnOptions::with_priority()`)
        - New idle subscriptions (only when the idle channel is enabled)
        - Messages from the mailbox
        - Idle events from subscribed streams (lowest priority, only polled when nothing above is ready; with `tokio` older than 1.44 there is one exception, see "Priority relative to messages" in the documentation of `Actor::on_idle`)
    c.  The idle channel is opt-in: enable it with `SpawnOptions::with_idle()` and spawn via `spawn_with_options`. When enabled, the actor registers `Stream`s of events (typically in `on_start`) via `ActorRef::subscribe_idle(stream)`. The runtime owns these streams and, whenever the mailbox is empty, calls `on_idle(&mut self, event, actor_weak)` for each yielded event. `on_idle` returns `Result<(), Self::Error>`: `Ok(())` continues, while `Err(e)` terminates the actor. The subscribed stream itself controls cadence and termination — keeping its timer/await state alive in the runtime rather than rebuilding it each loop iteration. Without `with_idle()`, the two idle arms are never selected, `subscribe_idle` fails with an `IdleSubscribeError` carrying `Error::IdleChannelNotEnabled`, and `on_idle` never fires.
    d.  If `on_start()` fails (returns `Err(e)`), the actor fails to start. The `run_actor_lifecycle` function will return `ActorResult::Failed { failure: ActorFailure::OnStart { error: e }, killed: false }`.
    e.  When the actor terminates (due to `on_idle()` errors, explicit stop/kill, or all references being dropped), the actor's `on_stop()` method is called for cleanup before the `JoinHandle` resolves to an appropriate `ActorResult`.

## 2. Message Passing (tell/ask)

This section explains how messages are sent to an actor using `ActorRef::tell` (fire-and-forget) and `ActorRef::ask` (request-reply) and how they are processed.

**Key Components:**
*   **`ActorRef<T>`:** Used by the client to send messages with compile-time type safety.
*   **`MailboxMessage::Envelope`:** Wraps the user's message and an optional `oneshot::Sender` for replies (used by `ask`).
*   **Mailbox Channel (`mpsc::channel`):** The primary channel for delivering messages to the actor.
*   **Type-erased payload (internal):** `ActorRef<T>` boxes each message together with its actor and message types, so the mailbox itself is not generic. The box dispatches to the actor's `Message<M>::handle` method through dynamic dispatch.
*   **`Message<M>::handle()`:** The user-defined method that processes the message.
*   **`oneshot::channel`:** Used by `ask` to receive a reply from the actor.

**Diagram:**

![Message Passing (tell and ask)](./Message%20Passing.png)

**Description:**
1.  **`tell(message)` (Fire-and-Forget):**
    a.  The client calls `actor_ref.tell(message)`.
    b.  `ActorRef::tell` wraps the `message` into a `MailboxMessage::Envelope` with the `reply_channel` field set to `None`.
    c.  The envelope is sent asynchronously to the actor's mailbox via the `mpsc::Sender` held by the `ActorRef`.
    d.  The actor's message loop, in its `tokio::select!` construct, receives the `MailboxMessage::Envelope` from its `mpsc::Receiver`.
    e.  The message loop hands the actor instance to the type-erased payload, which checks that the instance has the actor type the payload was created for (a `TypeId` comparison) and calls the matching `Message<M>::handle` method. The check cannot fail for a message sent through an `ActorRef<T>`, because a payload reaches only the mailbox of the `ActorRef<T>` that created it.
    f.  The actor processes the message. Since it was a `tell`, no reply is sent back through a dedicated channel.

2.  **`ask(message)` (Request-Reply):**
    a.  The client calls `actor_ref.ask(message).await`.
    b.  `ActorRef::ask` first creates a `tokio::sync::oneshot` channel for the reply.
    c.  It then wraps the `message` into a `MailboxMessage::Envelope`, placing the sender part of the `oneshot` channel into the `reply_channel` field.
    d.  The envelope is sent to the actor's mailbox (same as `tell`).
    e.  `ActorRef::ask` then `.await`s on the receiver part of the `oneshot` channel.
    f.  The actor's message loop receives and dispatches the message to the actor's `Message<M>::handle` method as described above.
    g.  After the actor's `handle` method completes, the type-erased payload boxes the returned reply.
    h.  Because a `reply_channel` (the `oneshot::Sender`) exists in the envelope, the payload sends the boxed reply through this `oneshot` channel. If the handler panics, or the actor stops before it processes the envelope, the sender is dropped without sending anything and `ask` returns `Error::Receive`.
    i.  The `ActorRef::ask` method, awaiting on the `oneshot::Receiver`, receives the reply, downcasts it to the expected type, and returns it to the client.

## 3. Actor Termination (stop/kill)

This section details how an actor is terminated using `ActorRef::stop` (graceful shutdown) or `ActorRef::kill` (immediate termination), and how this relates to `ActorResult`.

**Key Components:**
*   **`ActorRef<T>`:** Used by the client to initiate termination.
*   **`MailboxMessage::StopGracefully`:** A control message for graceful shutdown, sent via the main mailbox.
*   **`ControlSignal::Terminate`:** A control signal for immediate termination, sent via a dedicated, prioritized channel.
*   **Mailbox Channel & Terminate Channel:** Used to deliver these signals.
*   **Message Loop:** Handles these signals in its `tokio::select!` loop with biased priority for termination.
*   **`ActorResult<A>`:** An enum (`Completed`, `Failed`) indicating the outcome of the actor's lifecycle. The `Completed` variant includes the final actor state and a `killed` flag. The `Failed` variant includes the same flag and a `failure: ActorFailure<A>`, whose variant is the failure phase (`OnStart`, `OnIdle`, `OnStop`, `OnIdleThenOnStop`). Each variant carries the error; all but `OnStart` also carry the actor state, and `OnIdleThenOnStop` adds the `on_stop` cleanup error as `stop_error`.
*   **`JoinHandle<ActorResult<A>>`:** Resolves when the actor's task completes, providing the `ActorResult`.

**Diagram:**

![Actor Termination (stop and kill)](./Actor%20Termination.png)

**Description:**
1.  **`stop()` (Graceful Shutdown):**
    a.  The client calls `actor_ref.stop().await`.
    b.  `ActorRef::stop` sends a `MailboxMessage::StopGracefully(actor_ref)` message to the actor via its main mailbox channel.
    c.  The actor's message loop, in its `tokio::select!` construct, receives `StopGracefully` after it has processed the messages queued ahead of it.
    d.  If the priority channel is enabled, the message loop closes it, so new priority sends fail with `Error::Send`, and processes the priority messages still in it.
    e.  The message loop calls the actor's `on_stop(&actor_weak, false)` method to allow cleanup.
    f.  The message loop is terminated, and the actor task prepares to finish.
    g.  The `JoinHandle` resolves with `ActorResult::Completed { actor: final_actor_state, killed: false }`, or with `ActorResult::Failed { failure: ActorFailure::OnStop { actor: final_actor_state, error: e }, killed: false }` if `on_stop` returned `Err(e)`.

2.  **`kill()` (Immediate Termination):**
    a.  The client calls `actor_ref.kill()`.
    b.  `ActorRef::kill` sends a `ControlSignal::Terminate` message via the dedicated, prioritized termination channel (`terminate_sender`).
    c.  The actor's `tokio::select!` loop is `biased` to prioritize checking the `terminate_receiver`. Note this is **cooperative**: the terminate branch is only evaluated when the loop reaches `select!`, so a message handler (or `on_idle`) that is already running is *not* interrupted — it runs to completion first, and a handler blocked forever blocks the kill too.
    d.  Once control returns to the loop and `ControlSignal::Terminate` is observed:
        i.  The message loop calls `on_stop(&actor_weak, true)` with `killed: true`.
        ii. It breaks out of the message processing loop. Messages still queued in the mailbox and the priority channel are discarded without being processed.
    e.  The `JoinHandle` resolves with `ActorResult::Completed { actor: final_actor_state, killed: true }`, or with `ActorFailure::OnStop` and `killed: true` if `on_stop` returned an error.

3.  **`on_idle` returning `Err(_)`:**
    a.  If `on_idle` returns `Err(e)`, it signals a runtime failure. The message loop calls `on_stop(&actor_weak, false)` and the `JoinHandle` resolves with `ActorResult::Failed { failure: ActorFailure::OnIdle { actor: final_actor_state, error: e }, killed: false }`. If `on_stop` itself also fails during this cleanup, the failure is `ActorFailure::OnIdleThenOnStop { actor, error, stop_error }` instead, with the `on_stop` error in `stop_error`.

4.  **All `ActorRef`s dropped:**
    a.  If all `ActorRef` instances for an actor are dropped, all of its channels close together. A queued message holds a strong reference too, so messages already in a queue are processed first.
    b.  The message loop's first `select!` arm, `terminate_receiver.recv()`, returns `None`. If the loop polls while the last reference is still being dropped, the mailbox can return `None` first; the outcome is the same.
    c.  This triggers the actor termination sequence with `on_stop(&actor_weak, false)` being called.
    d.  The `JoinHandle` resolves as for `stop()`.

In all of these scenarios, the `ActorResult` provides the final state of the actor, allowing for potential recovery or inspection. The `on_stop` hook is called before the actor terminates to allow for cleanup. A panic in a lifecycle hook or a message handler is different: no `on_stop` call follows, and the `JoinHandle` resolves with a `JoinError` instead of an `ActorResult`.

## 4. Type Safety System

rsActor implements a comprehensive type safety system through compile-time checks of message and reply types.

**Key Components:**
*   **`ActorRef<T>`:** The primary reference type providing compile-time type safety.
*   **`#[message_handlers]` macro:** Generates the `Message<M>` implementations from `#[handler]` methods.
*   **`Message<M>` trait:** Defines the handler method for a specific message type along with its reply type.

**Diagram:**

![Type Safety System](./Type%20Safety%20System.png)

**Description:**
1.  **Compile-time Type Safety with `ActorRef<T>`:**
    a.  An `ActorRef<T>` can only send messages that the actor type `T` explicitly implements handlers for.
    b.  The Rust compiler enforces that message types match what the actor can handle.
    c.  Reply types from messages are also statically checked, ensuring type consistency across the entire message-passing chain.
    d.  This approach rejects a message the actor does not handle at compile time; no send can fail at runtime because of a message type.

2.  **Runtime Cost of a Message:**
    a.  Each message is boxed when it is sent, and the handler's future is boxed when the actor runs it. `ask` additionally allocates a `oneshot` channel and boxes the reply.
    b.  The actor starts the handler through one virtual call and polls the boxed future through dynamic dispatch. One `TypeId` comparison on the actor type precedes the handler and, for `ask`, one on the reply type follows it. These comparisons are internal invariants; a failure indicates a bug in rsactor, not in user code.
    c.  The channel code, the drop code of references and mailbox envelopes, and the shared body of `tell` and `ask` are not generic over the actor type. This reduces the code generated per actor type and per message type, at the cost of the actor type check in (b). The boxed payload (its handler call and its drop code) and the `*_with_timeout`, priority and `blocking_*` methods are still instantiated per actor and message type, and the actor's lifecycle task per actor type.

Message type errors are therefore caught during compilation rather than at runtime, and user code cannot make the type checks that remain at runtime fail. Delivery errors such as `Error::Send`, `Error::Receive` and `Error::Timeout` are still reported at runtime.

## 5. Actor Lifecycle Management

This section provides a comprehensive view of the actor lifecycle from creation to termination, including its states and transitions.

**Diagram:**

![Actor Lifecycle Management](./Actor%20Lifecycle.png)

**Description:**
The actor lifecycle consists of three main phases:

1. **Initialization Phase**: The actor is created via `on_start()`. If this fails, no actor instance exists.
2. **Processing Phase**: The actor processes messages and, when the idle channel is enabled via `SpawnOptions::with_idle()`, drives `on_idle()` from subscribed idle streams whenever the message queue is empty.
3. **Termination Phase**: The actor is cleaned up via `on_stop()` before the task completes.

Each phase can result in different `ActorResult` outcomes, providing detailed information about the actor's final state.

## 6. Error Handling Scenarios

This section details how different types of errors are handled throughout the actor lifecycle.

**Diagram:**

![Error Handling Scenarios](./Error%20Handling.png)

**Description:**
rsActor provides comprehensive error handling across all lifecycle phases:

1. **Initialization Errors**: Failed `on_start()` results in no actor instance being created.
2. **Runtime Errors**: Failed `on_idle()` terminates the actor but preserves the final state.
3. **Cleanup Errors**: Failed `on_stop()` is reported but doesn't prevent termination.
4. **Message Handler Errors**: Should be handled within handlers using error reply types.

The `FailurePhase` enum helps identify where errors occurred, enabling appropriate recovery strategies.
