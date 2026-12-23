# Communicating with Actors

Once an actor is spawned and you have its `ActorRef`, you can communicate with it by sending messages. `rsActor` provides two primary modes of message passing: "tell" (fire-and-forget) and "ask" (request-response).

`tell` and `ask`, and their timeout and priority variants, are asynchronous: each returns a `Future` that resolves when the operation completes (e.g., message enqueued for `tell`, or reply received for `ask`). The `blocking_*` methods do the same from a thread that cannot `.await`; see [Blocking Task Actors](creating_actors/blocking_task_actors.md).
