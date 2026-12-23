# Handler Demo

Two actor types, `CounterActor` and `LoggerActor`, that both handle `Ping` and `GetStatus`, kept in one collection through the handler traits. `TellHandler<M>` and `AskHandler<M, R>` erase the actor type and keep the message type, so a `Vec` can hold references to different actors that accept the same message. `WeakTellHandler<M>` and `WeakAskHandler<M, R>` are their weak forms. [Handler Traits](../advanced/handler_traits.md) describes the traits themselves.

## What to look at

- Demo 1 builds `Vec<Box<dyn TellHandler<Ping>>>` from `(&counter_actor).into()` and `(&logger_actor).into()` and calls `handler.tell(..)` on each element. The conversion exists for every `ActorRef<T>` whose actor handles the message.
- Demo 2 does the same with `Box<dyn AskHandler<GetStatus, Status>>`. Both actors return `Status` for `GetStatus`; the reply type is part of the trait, so an actor that answered with another type could not be put in this `Vec`.
- Demo 3 clones one handler with `clone_boxed()` and a whole `Vec` with `.clone()`. A clone refers to the same actor, as the identical identity lines of the output show.
- Demos 4 and 5 hold `Box<dyn WeakTellHandler<Ping>>` made from `ActorRef::downgrade(&actor).into()`. A weak handler cannot send: `upgrade()` returns `Option<Box<dyn TellHandler<Ping>>>`, and the strong handler it yields does. Demo 5 upgrades once and sends three messages through the result.
- Demo 6 goes the other way with `strong_handler.downgrade()`, and reads `identity()` and `is_alive()` through `as_control()` on the strong handler and `as_weak_control()` on the weak one.
- Demo 7 is the weak form of Demo 2, `Box<dyn WeakAskHandler<GetStatus, Status>>`.
- The cleanup section stops both actors and then asks the weak handlers of Demo 4 again. `is_alive()` is `false` and `upgrade()` returns `None`, although `main` still holds `ActorRef`s to both actors: an actor that has stopped cannot be upgraded to, whatever references remain.

## Source

`examples/handler_demo.rs`, without its license header:

```rust,ignore
{{#include ../../../examples/handler_demo.rs:4:}}
```

## Running

```bash
cargo run --example handler_demo
```

The last section of the output is:

```text
Weak handler after actor stop:
  - identity: handler_demo::CounterActor(#1), is_alive: false, can_upgrade: false
  - identity: handler_demo::LoggerActor(#2), is_alive: false, can_upgrade: false
```
