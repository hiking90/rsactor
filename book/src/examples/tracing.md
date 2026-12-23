# Tracing Demo

One actor driven through ten numbered steps, with a `tracing` subscriber printing what rsActor logs for each of them: `ask`, `tell_with_timeout`, an `ask_with_timeout` that times out, a handler whose reply is an `Err`, and a graceful stop. The example runs with and without the `tracing` feature, and the difference between the two outputs is what the feature adds. [Tracing & Observability](../advanced/tracing.md) lists the spans and their fields.

## What to look at

- `main` installs the subscriber with `tracing_subscriber::fmt().with_max_level(tracing::Level::DEBUG)`. rsActor emits its log events through the `tracing` crate whether or not the feature is on; the subscriber is what prints them.
- Without the feature, each send logs plain events such as `Sending ask message and waiting for reply` and `Ask reply received successfully`.
- With the feature, the same events are inside spans. `actor_ask` and `actor_ask_with_timeout` carry `actor_id`, `message_type` and `reply_type`; the events of the actor's own task are inside `actor_lifecycle`. The feature also adds one `DEBUG` event per handled message with the time the handler took.
- Step 6 calls `ask_with_timeout(SlowOperation(200), Duration::from_millis(150))`. The call returns `Error::Timeout`, and rsActor logs a `Dead letter` warning with `dead_letter.reason=timeout`. The handler is not cancelled: it runs to its end, and when it tries to reply, the actor logs `Reply not delivered - receiver no longer waiting`.
- Step 7 sends `FailingMessage`, whose handler returns `Result<String, String>` and always returns `Err`. That `Result` is the reply: `ask` returns `Ok(Err(..))`, and the caller decides what the inner `Err` means. The outer `Err` of `ask` is for a message that was not delivered or not answered.
- Step 7's reply arrives only after the `SlowOperation` of step 6 has finished, because an actor handles one message at a time.

## Source

`examples/tracing_demo.rs`, without its license header:

```rust,ignore
{{#include ../../../examples/tracing_demo.rs:4:}}
```

## Running

```bash
cargo run --example tracing_demo --features tracing
```

Step 2 of that run prints the following. The timestamp at the start of each log line is left out here, and the handler time differs between runs:

```text
2. Testing echo message (ask)...
DEBUG actor_ask{actor_id=tracing_demo::TracingDemoActor(#1) message_type=tracing_demo::Echo reply_type=alloc::string::String}: Sending ask message and waiting for reply
DEBUG actor_ask{actor_id=tracing_demo::TracingDemoActor(#1) message_type=tracing_demo::Echo reply_type=alloc::string::String}: Ask reply received successfully
DEBUG actor_lifecycle{actor_id=tracing_demo::TracingDemoActor(#1) actor_type=tracing_demo::TracingDemoActor}: Actor tracing_demo::TracingDemoActor(#1) processed actor_process_message in 31.75µs
Response: DemoActor echoes: Hello World!
```

The same step without the feature:

```bash
cargo run --example tracing_demo
```

```text
2. Testing echo message (ask)...
DEBUG Sending ask message and waiting for reply
DEBUG Ask reply received successfully
Response: DemoActor echoes: Hello World!
```

Steps 6 and 7 without the feature, where the late reply of step 6 shows up during step 7:

```text
6. Testing ask with timeout...
DEBUG Sending ask message with timeout timeout_ms=150
DEBUG Sending ask message and waiting for reply
 WARN Dead letter: message could not be delivered actor.id=1 actor.type_name="tracing_demo::TracingDemoActor" message.type_name="tracing_demo::SlowOperation" dead_letter.reason=timeout dead_letter.operation="ask"
Timeout occurred as expected: ask operation to actor tracing_demo::TracingDemoActor(#1) timed out after 150ms

7. Testing error handling...
DEBUG Sending ask message and waiting for reply
DEBUG Reply not delivered - receiver no longer waiting actor=tracing_demo::TracingDemoActor(#1) message_type=tracing_demo::SlowOperation
DEBUG Ask reply received successfully
The handler's Result arrived as the reply: Err("This message always fails for demonstration")
```
