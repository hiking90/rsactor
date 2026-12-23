# Metrics Demo

Reading an actor's metrics through its `ActorRef`: how many messages it has handled, how long handlers took on average and at most, how long the actor has been running, and when it was last active. The metrics exist only with the `metrics` feature. [Metrics](../advanced/metrics.md) describes each value.

## What to look at

- Every metrics call sits inside `#[cfg(feature = "metrics")]`. `ActorRef::metrics()` and the accessor methods are not defined without the feature, so the example compiles and runs either way and prints a note at the end when the feature is off.
- `actor_ref.metrics()` returns a `MetricsSnapshot`, a copy of all values at the time of the call. The example reads `message_count`, `avg_processing_time`, `max_processing_time`, `uptime` and `last_activity` from it.
- The same values are available one at a time: `actor_ref.message_count()`, `avg_processing_time()`, `max_processing_time()` and `uptime()`.
- Before any message is sent, `message_count` is 0 and `last_activity` is `None`.
- The actor code contains nothing for metrics. `WorkerActor` is a `#[derive(Actor)]` struct with three handlers, and the runtime records each handled message.
- A message is counted when its handler has returned, not when `tell` returns. The example sleeps 50 ms after the ten `FastTask` messages and 400 ms after the three `SlowTask` messages before it reads the count.
- The last read follows `ask(GetName)` without a sleep. The runtime sends the reply first and records the message after it, so this read can run before the count is updated. It prints 14 in most runs and can print 13.

## Source

`examples/metrics_demo.rs`, without its license header:

```rust,ignore
{{#include ../../../examples/metrics_demo.rs:4:}}
```

## Running

```bash
cargo run --example metrics_demo --features metrics
```

The durations differ between runs. The counts do not:

```text
Initial metrics:
  Message count: 0
  Uptime: 20.708µs
  Last activity: None

Sending 10 fast tasks...

After fast tasks:
  Message count: 10
  Avg processing time: 733ns
  Max processing time: 2.584µs

Sending 3 slow tasks (50ms, 100ms, 150ms)...

Final metrics snapshot:
  Message count: 13
  Avg processing time: 24.29524ms
  Max processing time: 155.157084ms
  Uptime: 457.295625ms
  Last activity: Some(SystemTime { tv_sec: 1798023737, tv_nsec: 231000000 })

Using individual accessor methods:
  actor_ref.message_count() = 13
  actor_ref.uptime() = 457.491042ms

Actor name (via ask): Worker-1
Message count after ask: 14
```

Without `--features metrics` the example prints none of these sections and ends with `Note: Run with --features metrics to see metrics output`.
