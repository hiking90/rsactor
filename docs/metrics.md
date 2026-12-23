# rsactor Metrics Guide

The rsactor Metrics system provides functionality for monitoring actor performance and health.

## Enabling the Feature

To use the metrics functionality, enable the `metrics` feature flag.

```toml
# Cargo.toml
[dependencies]
rsactor = { version = "0.18", features = ["metrics"] }
```

## Basic Usage

### Querying Metrics

Access actor metrics through `ActorRef`.

```rust
use rsactor::{message_handlers, spawn, Actor, ActorRef, MetricsSnapshot};
use std::time::Duration;

#[derive(Actor)]
struct MyActor;

struct Work;

#[message_handlers]
impl MyActor {
    #[handler]
    async fn handle_work(&mut self, _msg: Work, _ctx: &ActorRef<Self>) {
        // Message processing logic
    }
}

#[tokio::main]
async fn main() {
    let (actor_ref, _handle) = spawn::<MyActor>(MyActor);

    // Send messages
    for _ in 0..100 {
        actor_ref.tell(Work).await.unwrap();
    }

    // Wait for processing
    tokio::time::sleep(Duration::from_millis(100)).await;

    // Query metrics
    let metrics = actor_ref.metrics();
    println!("Messages processed: {}", metrics.message_count);
    println!("Avg processing time: {:?}", metrics.avg_processing_time);
    println!("Max processing time: {:?}", metrics.max_processing_time);
    println!("Uptime: {:?}", metrics.uptime);
    println!("Last activity: {:?}", metrics.last_activity);
}
```

### Individual Accessor Methods

You can also query individual metrics instead of the full snapshot.

<!-- doctest
use rsactor::{message_handlers, spawn, Actor, ActorRef, MetricsSnapshot};
use std::time::Duration;

#[derive(Actor)]
struct MyActor;
struct Work;

#[message_handlers]
impl MyActor {
    #[handler]
    async fn handle_work(&mut self, _msg: Work, _ctx: &ActorRef<Self>) {}
}

async fn example(actor_ref: ActorRef<MyActor>) -> rsactor::Result<()> {
{block}
Ok(())
}
-->

```rust
// Query individual metrics
let message_count = actor_ref.message_count();
let avg_time = actor_ref.avg_processing_time();
let max_time = actor_ref.max_processing_time();
let uptime = actor_ref.uptime();
```

## API Reference

### MetricsSnapshot

`MetricsSnapshot` is an immutable struct containing actor metrics at a point in time.

| Field | Type | Description |
|-------|------|-------------|
| `message_count` | `u64` | Total number of regular-mailbox messages processed |
| `avg_processing_time` | `Duration` | Average processing time per regular-mailbox message |
| `max_processing_time` | `Duration` | Maximum regular-mailbox processing time observed |
| `priority_message_count` | `u64` | Total number of priority-channel messages processed |
| `avg_priority_processing_time` | `Duration` | Average processing time per priority message |
| `max_priority_processing_time` | `Duration` | Maximum priority-message processing time observed |
| `idle_event_count` | `u64` | Number of idle events for which `on_idle` returned `Ok` |
| `avg_idle_processing_time` | `Duration` | Average time spent in `on_idle` per counted event |
| `max_idle_processing_time` | `Duration` | Maximum time spent in a single counted `on_idle` call |
| `uptime` | `Duration` | Time elapsed since actor started |
| `last_activity` | `Option<SystemTime>` | Timestamp of the last completed message (regular or priority) or idle event |

### ActorRef Metrics Methods

| Method | Return Type | Description |
|--------|-------------|-------------|
| `metrics()` | `MetricsSnapshot` | Full metrics snapshot |
| `message_count()` | `u64` | Number of regular-mailbox messages processed |
| `avg_processing_time()` | `Duration` | Average regular-mailbox processing time |
| `max_processing_time()` | `Duration` | Maximum regular-mailbox processing time |
| `priority_message_count()` | `u64` | Number of priority-channel messages processed |
| `avg_priority_processing_time()` | `Duration` | Average priority-message processing time |
| `max_priority_processing_time()` | `Duration` | Maximum priority-message processing time |
| `idle_event_count()` | `u64` | Number of idle events for which `on_idle` returned `Ok` |
| `avg_idle_processing_time()` | `Duration` | Average `on_idle` time per counted event |
| `max_idle_processing_time()` | `Duration` | Maximum `on_idle` time of a counted event |
| `uptime()` | `Duration` | Actor uptime |
| `last_activity()` | `Option<SystemTime>` | Timestamp of the last completed message or idle event |

The priority counters stay at zero for an actor spawned without `SpawnOptions::with_priority`, and the idle counters for one spawned without the idle channel (`SpawnOptions::with_idle` or `with_idle_capacity`).

## Usage Examples

### Tracking Delivery and Handling Failures

Metrics do not count delivery or handling failures. Such failures are surfaced as **dead letters** instead: structured `tracing` warnings, plus `dead_letter_count()` / `reset_dead_letter_count()` under the `test-utils` feature. See [`debugging_guide.md`](debugging_guide.md) for details.

### Performance Monitoring

```rust
let metrics = actor_ref.metrics();

// Detect slow message handlers
if metrics.max_processing_time > Duration::from_secs(1) {
    eprintln!(
        "Warning: Max processing time exceeds 1 second: {:?}",
        metrics.max_processing_time
    );
}

// Calculate throughput
let throughput = if metrics.uptime.as_secs() > 0 {
    metrics.message_count as f64 / metrics.uptime.as_secs_f64()
} else {
    0.0
};
println!("Throughput: {:.2} msg/sec", throughput);
```

### Periodic Monitoring

```rust
use std::time::Duration;

async fn monitor_actor(actor_ref: ActorRef<MyActor>) {
    while actor_ref.is_alive() {
        tokio::time::sleep(Duration::from_secs(10)).await;

        let m = actor_ref.metrics();
        println!(
            "[Monitor] messages={} avg={:?} max={:?} uptime={:?}",
            m.message_count,
            m.avg_processing_time,
            m.max_processing_time,
            m.uptime
        );
    }
}
```

### Querying Metrics After Actor Termination

Metrics remain accessible through `ActorRef` even after the actor has stopped.

```rust
let (actor_ref, handle) = spawn::<MyActor>(MyActor);

// Process messages
actor_ref.tell(Work).await?;

// Stop the actor
actor_ref.stop().await;
let _ = handle.await;

// Metrics are still accessible after stop
let final_metrics = actor_ref.metrics();
println!("Final message count: {}", final_metrics.message_count);
```

## Design Principles

### Lock-free Implementation

All metrics use `AtomicU64` for lock-free operations, minimizing performance overhead.

### Zero-cost Abstraction

When the `metrics` feature is disabled, all related code is completely excluded from compilation. If metrics are not needed in production, disable the feature to eliminate any overhead.

### Eventual Consistency

During concurrent reads/writes, each underlying counter is read atomically, but the snapshot as a whole may not reflect exactly the same point in time. Derived values (the averages) are computed from two separately-read counters and are clamped to their corresponding maxima so `avg <= max` always holds; the residual skew is bounded by a single message's duration. There is also no ordering guarantee between an `ask` reply and the metrics that recorded it — immediately after `ask().await` resolves, the counters may not yet include that message. This is sufficient for monitoring purposes and is an intentional design choice to maintain lock-free performance.

### Overflow Protection

- Individual durations are capped at `u64::MAX` nanoseconds (~584 years)
- The summed processing time is not capped: it wraps around once the sum exceeds the same limit

## Running the Example

```bash
# Basic execution
cargo run --example metrics_demo --features metrics

# With tracing enabled
cargo run --example metrics_demo --features "metrics tracing"
```

## Building Without the Feature Flag

When building without the `metrics` feature, metrics-related APIs do not exist.

```rust
// Compilation error without metrics feature
// actor_ref.metrics(); // Method does not exist

// Handle with conditional compilation
#[cfg(feature = "metrics")]
{
    let metrics = actor_ref.metrics();
    println!("Messages: {}", metrics.message_count);
}

#[cfg(not(feature = "metrics"))]
println!("Metrics feature is not enabled");
```

## Monitoring System Integration

rsactor only exposes metrics. Integration with monitoring systems like Prometheus, Grafana, or DataDog is the user's responsibility.

```rust
// Example: Converting to Prometheus format
fn to_prometheus_format(actor_name: &str, m: &MetricsSnapshot) -> String {
    let samples = [
        (
            "actor_message_count",
            "counter",
            "Total messages processed",
            m.message_count as f64,
        ),
        (
            "actor_processing_time_avg",
            "gauge",
            "Average processing time in seconds",
            m.avg_processing_time.as_secs_f64(),
        ),
        (
            "actor_processing_time_max",
            "gauge",
            "Max processing time in seconds",
            m.max_processing_time.as_secs_f64(),
        ),
    ];

    let mut out = String::new();
    for (name, kind, help, value) in samples {
        out.push_str(&format!("# HELP {name} {help}\n"));
        out.push_str(&format!("# TYPE {name} {kind}\n"));
        out.push_str(&format!("{name}{{actor=\"{actor_name}\"}} {value}\n"));
    }
    out
}
```
