# Dining Philosophers

Five philosophers sit at a round table with five forks, one between each pair of neighbours. A philosopher alternates between thinking and eating, and needs the fork on the left and the fork on the right to eat. If every philosopher picks up one fork and waits for the other, nobody eats: that is the deadlock the problem is known for.

The example models the table and each philosopher as an actor. The forks are state of the `Table` actor, and a philosopher gets or returns one by sending the table a message.

## Structure

- `Table` owns `forks: Vec<bool>`, where `true` means the fork is on the table. It answers `RequestFork` with a `bool` and takes forks back through `ReleaseFork`. Fork `i` is the left fork of philosopher `i` and the right fork of the philosopher before, with fork 0 shared by philosophers 0 and 4; `handle_request_fork` computes the index as `id` for `ForkSide::Left` and `(id + 1) % n` for `ForkSide::Right`.
- `Philosopher` holds an `ActorRef<Table>`, the flags `has_left_fork` and `has_right_fork`, and `eat_count`. It drives itself with two messages that it sends to its own `ActorRef`: `StartThinking` and `StartEating`.

## What to look at

- `Philosopher::on_start` sends `RegisterPhilosopher` to the table and `StartThinking` to itself. The `ActorRef` passed to `on_start` is usable there, and the message waits in the mailbox until `on_start` has returned.
- `handle_start_thinking` sleeps for a random time, then asks the table for the left fork with `table_ref.ask(RequestFork { .. })`. Only when the reply is `true` does it ask for the right fork. With both forks it sends itself `StartEating`.
- The table never makes a philosopher wait for a fork. `handle_request_fork` replies `false` at once when the fork is taken. A philosopher that is refused the right fork sends `ReleaseFork` for the left one and goes back to thinking. No philosopher keeps a fork while it waits for another one to become free, which is the condition the deadlock needs.
- Requests for forks use `ask`, because the philosopher needs the answer. Releases and the messages to itself use `tell`.
- Two philosophers cannot be granted the same fork: the table handles one message at a time, so the check `self.forks[fork_idx]` and the assignment that follows it are not interleaved with another request. The example has no lock.
- Each cycle is one handler run that ends by sending the next message to the same actor, so a stop signal gets its turn between two cycles.
- `main` stops the philosophers first, awaits their join handles with `join_all`, and stops the table last, so that the forks returned during shutdown still reach the table. The eat counts are read from the actor values in `ActorResult::Completed`.
- Philosophers and table hold `ActorRef`s to each other (`table_ref`, and the table's `philosophers` map), so none of them would stop because its references were dropped. `main` stops each one.

### What the example does not do

- Nothing guarantees that every philosopher eats. A philosopher whose neighbours keep getting the forks first can go without a meal for the whole run.
- A philosopher that is stopped after it was granted its forks and before it ate does not return them. `stop()` lets the running handler finish and discards messages that arrive after the stop signal, and the `StartEating` it sent to itself is one of those. The run below ends with `Forks remaining: [false, true, true, true, false]` for that reason: philosopher 4 held forks 4 and 0. Returning them would take an `on_stop` in `Philosopher`, which the example leaves out.

## Source

`examples/dining_philosophers.rs`, without its license header:

```rust,ignore
{{#include ../../../examples/dining_philosophers.rs:4:}}
```

## Running

```bash
cargo run --example dining_philosophers
```

The run takes between five and seven seconds: `SIMULATION_TIME_MS` is 5000, and the handlers that are running at that point finish first. Think and eat times are random, so every run differs. One run ended like this:

```text
Waiting for table to terminate...
Table terminated normally. Forks remaining: [false, true, true, true, false]

--- Final Eat Counts ---
Philosopher 0 (Socrates #0): 2 meals
Philosopher 1 (Plato #1): 1 meals
Philosopher 2 (Aristotle #2): 3 meals
Philosopher 3 (Descartes #3): 1 meals
Philosopher 4 (Kant #4): 1 meals
------------------------

System has been shut down. Simulation complete.
```

During shutdown the log shows `Dead letter` warnings with `dead_letter.reason=discarded at shutdown`, one per philosopher in this run. Each is the message a philosopher sent to itself after its stop signal was queued.
