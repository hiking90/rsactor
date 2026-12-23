// Copyright 2022 Jeff Kim <hiking90@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Tests for blocking methods when no tokio runtime is active.
//! These tests verify that `blocking_tell` and `blocking_ask` wait on the
//! calling thread, with and without a timeout, when called outside of any
//! tokio context.

use std::time::Duration;

use rsactor::{spawn, spawn_with_options, Actor, ActorRef, Message, SpawnOptions};

// Test Actor for runtime-less environment tests
struct RuntimelessTestActor {
    counter: i32,
}

impl Actor for RuntimelessTestActor {
    type Args = i32;
    type Error = anyhow::Error;
    type IdleEvent = ();

    async fn on_start(args: Self::Args, _actor_ref: &ActorRef<Self>) -> Result<Self, Self::Error> {
        Ok(Self { counter: args })
    }
}

// Test messages
#[derive(Debug)]
struct IncrementMsg(i32);

#[derive(Debug)]
struct GetCounterMsg;

impl Message<IncrementMsg> for RuntimelessTestActor {
    type Reply = ();
    async fn handle(&mut self, msg: IncrementMsg, _: &ActorRef<Self>) -> Self::Reply {
        self.counter += msg.0;
    }
}

impl Message<GetCounterMsg> for RuntimelessTestActor {
    type Reply = i32;
    async fn handle(&mut self, _msg: GetCounterMsg, _: &ActorRef<Self>) -> Self::Reply {
        self.counter
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn test_tell_blocking_without_runtime() {
    let (actor_ref, handle) = spawn::<RuntimelessTestActor>(0);

    // Give actor time to start
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Test blocking call from std::thread (no tokio context)
    let actor_ref_clone = actor_ref.clone();
    let thread_result = std::thread::spawn(move || {
        println!("Calling blocking_tell from std::thread without runtime context...");
        let result = actor_ref_clone.blocking_tell(IncrementMsg(42), None);
        println!("blocking_tell result: {:?}", result);
        result
    })
    .join()
    .expect("Thread should not panic");

    assert!(
        thread_result.is_ok(),
        "blocking_tell should succeed without existing runtime: {:?}",
        thread_result
    );

    // Allow time for message processing
    tokio::time::sleep(Duration::from_millis(100)).await;

    // Verify the message was processed
    let final_counter = actor_ref
        .ask(GetCounterMsg)
        .await
        .expect("Failed to get counter");
    println!("Final counter value: {}", final_counter);
    assert_eq!(final_counter, 42);

    actor_ref.stop().await;
    handle.await.expect("Actor task failed");
}

#[tokio::test(flavor = "multi_thread")]
async fn test_ask_blocking_without_runtime() {
    let (actor_ref, handle) = spawn::<RuntimelessTestActor>(100);

    // Give actor time to start
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Test blocking call from std::thread (no tokio context)
    let actor_ref_clone = actor_ref.clone();
    let thread_result = std::thread::spawn(move || {
        println!("Calling ask_blocking from std::thread without runtime context...");
        // let result = actor_ref_clone.blocking_tell(IncrementMsg(100));
        let result = actor_ref_clone.blocking_ask(GetCounterMsg, None);
        println!("ask_blocking result: {:?}", result);
        result
    })
    .join()
    .expect("Thread should not panic");

    match thread_result {
        Ok(value) => {
            assert_eq!(value, 100, "Should get initial counter value");
        }
        Err(e) => {
            panic!(
                "ask_blocking should succeed without existing runtime: {:?}",
                e
            );
        }
    }

    actor_ref.stop().await;
    handle.await.expect("Actor task failed");
}

#[tokio::test(flavor = "multi_thread")]
async fn test_multiple_blocking_calls_without_runtime() {
    let (actor_ref, handle) = spawn::<RuntimelessTestActor>(0);

    // Give actor time to start
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Test multiple blocking calls in sequence from std::thread (no tokio context)
    let actor_ref_clone = actor_ref.clone();
    let thread_result = std::thread::spawn(move || {
        println!("Testing multiple blocking calls from std::thread without runtime...");

        // First increment
        let result1 = actor_ref_clone.blocking_tell(IncrementMsg(10), None);
        if result1.is_err() {
            return Err(format!("First blocking_tell failed: {:?}", result1));
        }

        // Get current value (this should work even though we just did tell)
        let result2 = actor_ref_clone.blocking_ask(GetCounterMsg, None);
        if result2.is_err() {
            return Err(format!("blocking_ask failed: {:?}", result2));
        }

        // Second increment
        let result3 = actor_ref_clone.blocking_tell(IncrementMsg(5), None);
        if result3.is_err() {
            return Err(format!("Second blocking_tell failed: {:?}", result3));
        }

        // Final value check
        let final_result = actor_ref_clone.blocking_ask(GetCounterMsg, None);
        match final_result {
            Ok(value) => {
                if value == 15 {
                    Ok(value)
                } else {
                    Err(format!(
                        "Final counter should be 15 (10 + 5), got: {}",
                        value
                    ))
                }
            }
            Err(e) => Err(format!("Final blocking_ask failed: {:?}", e)),
        }
    })
    .join()
    .expect("Thread should not panic");

    match thread_result {
        Ok(final_value) => {
            assert_eq!(final_value, 15, "Final counter should be 15 (10 + 5)");
        }
        Err(error_msg) => {
            panic!("{}", error_msg);
        }
    }

    // Verify final state from the tokio context as well
    let final_counter = actor_ref
        .ask(GetCounterMsg)
        .await
        .expect("Failed to get counter");
    assert_eq!(final_counter, 15);

    actor_ref.stop().await;
    handle.await.expect("Actor task failed");
}

#[tokio::test(flavor = "multi_thread")]
async fn test_blocking_calls_without_timeout_and_without_runtime() {
    let (actor_ref, handle) = spawn::<RuntimelessTestActor>(50);

    // Give actor time to start
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Test blocking calls without timeout from std::thread (no tokio context)
    let actor_ref_clone = actor_ref.clone();
    let thread_result = std::thread::spawn(move || {
        println!("Testing blocking calls without timeout from std::thread without runtime...");

        // blocking_tell without timeout
        let result1 = actor_ref_clone.blocking_tell(IncrementMsg(25), None);
        if result1.is_err() {
            return Err(format!("blocking_tell failed: {:?}", result1));
        }

        // blocking_ask without timeout
        let result2 = actor_ref_clone.blocking_ask(GetCounterMsg, None);
        match result2 {
            Ok(value) => {
                if value == 75 {
                    Ok(value)
                } else {
                    Err(format!("Counter should be 75 (50 + 25), got: {}", value))
                }
            }
            Err(e) => Err(format!("blocking_ask failed: {:?}", e)),
        }
    })
    .join()
    .expect("Thread should not panic");

    match thread_result {
        Ok(final_value) => {
            assert_eq!(final_value, 75, "Counter should be 75 (50 + 25)");
        }
        Err(error_msg) => {
            panic!("{}", error_msg);
        }
    }

    actor_ref.stop().await;
    handle.await.expect("Actor task failed");
}

#[tokio::test(flavor = "multi_thread")]
async fn test_blocking_tell_with_timeout() {
    let (actor_ref, handle) = spawn::<RuntimelessTestActor>(0);

    // Give actor time to start
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Test blocking_tell with timeout from std::thread (no tokio context)
    let actor_ref_clone = actor_ref.clone();
    let thread_result = std::thread::spawn(move || {
        println!("Calling blocking_tell with timeout from std::thread without runtime context...");
        let result = actor_ref_clone.blocking_tell(IncrementMsg(42), Some(Duration::from_secs(5)));
        println!("blocking_tell with timeout result: {:?}", result);
        result
    })
    .join()
    .expect("Thread should not panic");

    assert!(
        thread_result.is_ok(),
        "blocking_tell with timeout should succeed: {:?}",
        thread_result
    );

    // Allow time for message processing
    tokio::time::sleep(Duration::from_millis(100)).await;

    // Verify the message was processed
    let final_counter = actor_ref
        .ask(GetCounterMsg)
        .await
        .expect("Failed to get counter");
    println!("Final counter value: {}", final_counter);
    assert_eq!(final_counter, 42);

    actor_ref.stop().await;
    handle.await.expect("Actor task failed");
}

#[tokio::test(flavor = "multi_thread")]
async fn test_blocking_ask_with_timeout() {
    let (actor_ref, handle) = spawn::<RuntimelessTestActor>(100);

    // Give actor time to start
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Test blocking_ask with timeout from std::thread (no tokio context)
    let actor_ref_clone = actor_ref.clone();
    let thread_result = std::thread::spawn(move || {
        println!("Calling blocking_ask with timeout from std::thread without runtime context...");
        let result = actor_ref_clone.blocking_ask(GetCounterMsg, Some(Duration::from_secs(5)));
        println!("blocking_ask with timeout result: {:?}", result);
        result
    })
    .join()
    .expect("Thread should not panic");

    match thread_result {
        Ok(value) => {
            assert_eq!(value, 100, "Should get initial counter value");
        }
        Err(e) => {
            panic!(
                "blocking_ask with timeout should succeed without existing runtime: {:?}",
                e
            );
        }
    }

    actor_ref.stop().await;
    handle.await.expect("Actor task failed");
}

#[tokio::test(flavor = "multi_thread")]
async fn test_blocking_with_timeout_inside_tokio_context() {
    // Test that blocking methods with timeout work even inside tokio spawn_blocking.
    // On a multi-thread runtime that thread waits inside block_in_place.
    let (actor_ref, handle) = spawn::<RuntimelessTestActor>(0);

    // Give actor time to start
    tokio::time::sleep(Duration::from_millis(50)).await;

    let actor_ref_clone = actor_ref.clone();
    let join_handle = tokio::task::spawn_blocking(move || {
        // blocking_tell with timeout inside spawn_blocking
        let tell_result =
            actor_ref_clone.blocking_tell(IncrementMsg(10), Some(Duration::from_secs(5)));
        assert!(
            tell_result.is_ok(),
            "blocking_tell with timeout should succeed: {:?}",
            tell_result
        );

        // blocking_ask with timeout inside spawn_blocking
        let ask_result = actor_ref_clone.blocking_ask(GetCounterMsg, Some(Duration::from_secs(5)));
        assert!(
            ask_result.is_ok(),
            "blocking_ask with timeout should succeed: {:?}",
            ask_result
        );

        ask_result.unwrap()
    });

    let counter_value = join_handle.await.expect("Blocking task panicked");
    assert_eq!(counter_value, 10, "Counter should be 10 after increment");

    actor_ref.stop().await;
    handle.await.expect("Actor task failed");
}

#[tokio::test(flavor = "multi_thread")]
async fn test_blocking_ask_timeout_on_stopped_actor() {
    let (actor_ref, handle) = spawn::<RuntimelessTestActor>(0);

    // Stop the actor first
    actor_ref.stop().await;
    handle.await.expect("Actor task failed");

    // Test blocking_ask with timeout on stopped actor
    let actor_ref_clone = actor_ref.clone();
    let thread_result = std::thread::spawn(move || {
        actor_ref_clone.blocking_ask(GetCounterMsg, Some(Duration::from_secs(1)))
    })
    .join()
    .expect("Thread should not panic");

    assert!(
        thread_result.is_err(),
        "blocking_ask on stopped actor should fail"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn test_blocking_tell_timeout_on_stopped_actor() {
    let (actor_ref, handle) = spawn::<RuntimelessTestActor>(0);

    // Stop the actor first
    actor_ref.stop().await;
    handle.await.expect("Actor task failed");

    // Test blocking_tell with timeout on stopped actor
    let actor_ref_clone = actor_ref.clone();
    let thread_result = std::thread::spawn(move || {
        actor_ref_clone.blocking_tell(IncrementMsg(1), Some(Duration::from_secs(1)))
    })
    .join()
    .expect("Thread should not panic");

    assert!(
        thread_result.is_err(),
        "blocking_tell on stopped actor should fail"
    );
}

// The following tests cover the `async fn -> sync fn -> blocking_*` bridge.
// On a multi-thread runtime the blocking_* APIs detect the current runtime
// and wait on the calling thread inside `block_in_place`. Before that
// change, calling `blocking_tell(_, None)` directly from an async context
// would panic because tokio's `blocking_send` rejects async contexts.

#[tokio::test(flavor = "multi_thread")]
async fn test_blocking_tell_from_async_multi_thread_context() {
    let (actor_ref, handle) = spawn::<RuntimelessTestActor>(0);

    // No timeout: this would panic on the old code path because it called
    // `blocking_send` directly. The block_in_place fast path makes it safe.
    actor_ref
        .blocking_tell(IncrementMsg(7), None)
        .expect("blocking_tell (no timeout) from async ctx should succeed");

    // With timeout: takes the same fast path; verify it still works.
    actor_ref
        .blocking_tell(IncrementMsg(3), Some(Duration::from_secs(5)))
        .expect("blocking_tell (timeout) from async ctx should succeed");

    let counter = actor_ref
        .ask(GetCounterMsg)
        .await
        .expect("Failed to get counter");
    assert_eq!(counter, 10);

    actor_ref.stop().await;
    handle.await.expect("Actor task failed");
}

#[tokio::test(flavor = "multi_thread")]
async fn test_blocking_ask_from_async_multi_thread_context() {
    let (actor_ref, handle) = spawn::<RuntimelessTestActor>(42);

    // No timeout: previously would panic from async ctx. Fast path makes it safe.
    let val = actor_ref
        .blocking_ask(GetCounterMsg, None)
        .expect("blocking_ask (no timeout) from async ctx should succeed");
    assert_eq!(val, 42);

    let val = actor_ref
        .blocking_ask(GetCounterMsg, Some(Duration::from_secs(5)))
        .expect("blocking_ask (timeout) from async ctx should succeed");
    assert_eq!(val, 42);

    actor_ref.stop().await;
    handle.await.expect("Actor task failed");
}

// A deadline on the fast path is kept by the calling thread, not by the caller's
// runtime. The next tests take that runtime out of service in three ways.

/// Never returns.
struct StallMsg;

impl Message<StallMsg> for RuntimelessTestActor {
    type Reply = ();
    async fn handle(&mut self, _: StallMsg, _: &ActorRef<Self>) -> Self::Reply {
        std::future::pending().await
    }
}

/// Spawns an actor that stays in its handler with both of its queues full.
fn spawn_stalled(runtime: &tokio::runtime::Runtime) -> ActorRef<RuntimelessTestActor> {
    runtime.block_on(async {
        let opts = SpawnOptions::new().mailbox_capacity(1).with_priority();
        let (actor_ref, _handle) = spawn_with_options::<RuntimelessTestActor>(0, opts);
        actor_ref.tell(StallMsg).await.unwrap();
        // Admitted once the actor has taken the first message.
        actor_ref.tell(IncrementMsg(1)).await.unwrap();
        actor_ref
            .blocking_tell_priority(IncrementMsg(1), Duration::ZERO)
            .unwrap();
        actor_ref
    })
}

type BoundedCall = fn(&ActorRef<RuntimelessTestActor>, Duration) -> rsactor::Result<()>;

const BOUNDED_CALLS: [(&str, BoundedCall); 4] = [
    ("blocking_tell", |actor_ref, timeout| {
        actor_ref.blocking_tell(IncrementMsg(1), Some(timeout))
    }),
    ("blocking_ask", |actor_ref, timeout| {
        actor_ref
            .blocking_ask(GetCounterMsg, Some(timeout))
            .map(drop)
    }),
    ("blocking_tell_priority", |actor_ref, timeout| {
        actor_ref.blocking_tell_priority(IncrementMsg(1), timeout)
    }),
    ("blocking_ask_priority", |actor_ref, timeout| {
        actor_ref
            .blocking_ask_priority(GetCounterMsg, timeout)
            .map(drop)
    }),
];

/// With more calls blocked than the runtime has threads, nothing runs on it.
#[test]
fn test_deadline_passes_when_blocked_calls_use_up_the_runtime() {
    const CALLS: usize = 8;

    for (name, call) in BOUNDED_CALLS {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .max_blocking_threads(1)
            .enable_time()
            .build()
            .unwrap();
        let actor_ref = spawn_stalled(&runtime);
        let (done, finished) = std::sync::mpsc::channel();
        for _ in 0..CALLS {
            let (actor_ref, done) = (actor_ref.clone(), done.clone());
            runtime.spawn(async move {
                let _ = done.send(call(&actor_ref, Duration::from_millis(50)));
            });
        }
        let results: Vec<_> = (0..CALLS)
            .map_while(|_| finished.recv_timeout(Duration::from_secs(10)).ok())
            .collect();
        // Before the assertions: dropping a runtime that stands still blocks.
        runtime.shutdown_background();

        assert_eq!(results.len(), CALLS, "{name}: calls did not return");
        for result in results {
            assert!(
                matches!(result, Err(rsactor::Error::Timeout { .. })),
                "{name}: {result:?}"
            );
        }
    }
}

#[test]
fn test_deadline_passes_in_a_runtime_without_time_driver() {
    let runtime = tokio::runtime::Builder::new_multi_thread().build().unwrap();
    let actor_ref = spawn_stalled(&runtime);
    for (name, call) in BOUNDED_CALLS {
        let result = runtime.block_on(async { call(&actor_ref, Duration::from_millis(50)) });
        assert!(
            matches!(result, Err(rsactor::Error::Timeout { .. })),
            "{name}: {result:?}"
        );
    }
}

#[test]
fn test_deadline_passes_when_the_callers_runtime_shuts_down() {
    let multi_thread = || {
        tokio::runtime::Builder::new_multi_thread()
            .enable_time()
            .build()
            .unwrap()
    };
    let runtime = multi_thread();
    let actor_ref = spawn_stalled(&runtime);
    for (name, call) in BOUNDED_CALLS {
        let callers = multi_thread();
        let (started, has_started) = std::sync::mpsc::channel();
        let (done, finished) = std::sync::mpsc::channel();
        let actor_ref = actor_ref.clone();
        callers.spawn_blocking(move || {
            started.send(()).unwrap();
            let _ = done.send(call(&actor_ref, Duration::from_millis(500)));
        });
        has_started.recv().unwrap();
        std::thread::sleep(Duration::from_millis(50)); // lets the call begin to wait
        callers.shutdown_background();

        // Disconnected if the call panicked.
        let result = finished.recv_timeout(Duration::from_secs(10));
        assert!(
            matches!(result, Ok(Err(rsactor::Error::Timeout { .. }))),
            "{name}: {result:?}"
        );
    }
}

/// A `LocalSet` gives its task a coop budget for each poll, and `block_in_place`
/// does not suspend it on a thread that has only entered the runtime. The task does
/// not yield here, so calls that used that budget would soon have none left.
#[test]
fn test_deadline_calls_do_not_use_up_the_callers_coop_budget() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (actor_ref, _handle) = runtime.block_on(async { spawn::<RuntimelessTestActor>(7) });

    let _context = runtime.enter();
    let tasks = tokio::task::LocalSet::new();
    let calls = tasks.spawn_local(async move {
        for i in 0..100 {
            let reply = actor_ref.blocking_ask(GetCounterMsg, Some(Duration::from_secs(5)));
            assert!(matches!(reply, Ok(7)), "call {i}: {reply:?}");
        }
    });
    futures::executor::block_on(tasks);
    futures::executor::block_on(calls).unwrap();
}

// A message that is not admitted is dropped by the call itself, on the calling
// thread. The next tests observe that through the `Drop` of the message.

type CallWith<M> = fn(&ActorRef<RuntimelessTestActor>, M, Duration) -> rsactor::Result<()>;

/// The four calls that take a timeout, sending a message of the caller's choice.
fn bounded_calls_with<M: Send + 'static>() -> [(&'static str, CallWith<M>); 4]
where
    RuntimelessTestActor: Message<M, Reply = ()>,
{
    [
        ("blocking_tell", |actor_ref, msg, timeout| {
            actor_ref.blocking_tell(msg, Some(timeout))
        }),
        ("blocking_ask", |actor_ref, msg, timeout| {
            actor_ref.blocking_ask(msg, Some(timeout))
        }),
        ("blocking_tell_priority", |actor_ref, msg, timeout| {
            actor_ref.blocking_tell_priority(msg, timeout)
        }),
        ("blocking_ask_priority", |actor_ref, msg, timeout| {
            actor_ref.blocking_ask_priority(msg, timeout)
        }),
    ]
}

/// Its `Drop` spawns a task that reports to the test.
struct SpawnsOnDrop(std::sync::mpsc::Sender<()>);

impl Drop for SpawnsOnDrop {
    fn drop(&mut self) {
        let task_ran = self.0.clone();
        tokio::spawn(async move { task_ran.send(()) });
    }
}

impl Message<SpawnsOnDrop> for RuntimelessTestActor {
    type Reply = ();
    async fn handle(&mut self, _: SpawnsOnDrop, _: &ActorRef<Self>) -> Self::Reply {}
}

/// A message that is not delivered is dropped where its `Drop` reaches the
/// caller's runtime: on a worker of a multi-thread runtime, and on a thread
/// that a `current_thread` runtime lets block.
#[test]
fn test_undelivered_message_is_dropped_in_the_callers_runtime() {
    let multi_thread = tokio::runtime::Runtime::new().unwrap();
    // Without a time driver: the deadline does not use the caller's runtime.
    let current_thread = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();

    for (name, call) in bounded_calls_with::<SpawnsOnDrop>() {
        for (caller, callers, on_blocking_thread) in [
            ("multi_thread worker", &multi_thread, false),
            ("current_thread spawn_blocking", &current_thread, true),
        ] {
            for mailbox_closes in [false, true] {
                let case = format!("{name}, {caller}, mailbox closes: {mailbox_closes}");
                let actors = tokio::runtime::Runtime::new().unwrap();
                let actor_ref = spawn_stalled(&actors);
                let (task_ran, reported) = std::sync::mpsc::channel();
                let timeout = Duration::from_millis(if mailbox_closes { 10_000 } else { 50 });
                let call = move || call(&actor_ref, SpawnsOnDrop(task_ran), timeout);
                let result = if on_blocking_thread {
                    callers.spawn_blocking(call)
                } else {
                    callers.spawn(async move { call() })
                };
                if mailbox_closes {
                    std::thread::sleep(Duration::from_millis(50)); // lets the call begin to wait
                    actors.shutdown_background();
                }

                let result = callers.block_on(result).expect("the call panicked");
                match result {
                    Err(rsactor::Error::Send { .. }) if mailbox_closes => {}
                    Err(rsactor::Error::Timeout { .. }) if !mailbox_closes => {}
                    other => panic!("{case}: {other:?}"),
                }
                // Waits on another thread, so that a current_thread runtime
                // runs the task in the meantime.
                let reported = callers.block_on(async {
                    tokio::task::spawn_blocking(move || {
                        reported.recv_timeout(Duration::from_secs(10))
                    })
                    .await
                    .unwrap()
                });
                assert_eq!(reported, Ok(()), "{case}: the task did not run");
            }
        }
    }
}

/// Its `Drop` reports the thread it runs on.
struct ReportsDropThread(std::sync::mpsc::Sender<std::thread::ThreadId>);

impl Drop for ReportsDropThread {
    fn drop(&mut self) {
        let _ = self.0.send(std::thread::current().id());
    }
}

impl Message<ReportsDropThread> for RuntimelessTestActor {
    type Reply = ();
    async fn handle(&mut self, _: ReportsDropThread, _: &ActorRef<Self>) -> Self::Reply {}
}

/// The call does not hand the message to another thread to wait: the one that
/// drops it is the one that called.
#[test]
fn test_undelivered_message_is_dropped_on_the_calling_thread() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let actor_ref = spawn_stalled(&runtime);
    for (name, call) in bounded_calls_with::<ReportsDropThread>() {
        for in_runtime in [false, true] {
            let _context = in_runtime.then(|| runtime.enter());
            let (dropped_on, reported) = std::sync::mpsc::channel();
            let result = call(
                &actor_ref,
                ReportsDropThread(dropped_on),
                Duration::from_millis(50),
            );
            assert!(
                matches!(result, Err(rsactor::Error::Timeout { .. })),
                "{name}, in runtime: {in_runtime}: {result:?}"
            );
            assert_eq!(
                reported.try_recv(),
                Ok(std::thread::current().id()),
                "{name}, in runtime: {in_runtime}"
            );
        }
    }
}

/// Its `Drop` starts blocking work that ends when the test lets it, or after
/// three seconds.
struct BlocksPoolOnDrop(Option<std::sync::mpsc::Receiver<()>>);

impl Drop for BlocksPoolOnDrop {
    fn drop(&mut self) {
        let gate = self.0.take().unwrap();
        tokio::task::spawn_blocking(move || {
            let _ = gate.recv_timeout(Duration::from_secs(3));
        });
    }
}

impl Message<BlocksPoolOnDrop> for RuntimelessTestActor {
    type Reply = ();
    async fn handle(&mut self, _: BlocksPoolOnDrop, _: &ActorRef<Self>) -> Self::Reply {}
}

/// The blocking work belongs to the caller's runtime, and the call does not
/// wait for it. A runtime made for the call would, when it is dropped.
#[test]
fn test_blocking_work_started_by_a_drop_does_not_extend_the_call() {
    let actors = tokio::runtime::Runtime::new().unwrap();
    let stalled = spawn_stalled(&actors);
    for (name, call) in bounded_calls_with::<BlocksPoolOnDrop>() {
        let actor_ref = stalled.clone();
        let callers = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let (open, gate) = std::sync::mpsc::channel();
        let started = std::time::Instant::now();
        let result = callers.block_on(async {
            tokio::task::spawn_blocking(move || {
                call(
                    &actor_ref,
                    BlocksPoolOnDrop(Some(gate)),
                    Duration::from_millis(50),
                )
            })
            .await
            .expect("the call panicked")
        });
        let elapsed = started.elapsed();
        // Ends the blocking work, which dropping `callers` waits for.
        drop(open);

        assert!(
            matches!(result, Err(rsactor::Error::Timeout { .. })),
            "{name}: {result:?}"
        );
        assert!(elapsed < Duration::from_millis(1500), "{name}: {elapsed:?}");
    }
}

/// Its `Drop` panics, without running the panic hook.
struct PanicsOnDrop;

const DROP_PANIC: &str = "drop of an undelivered message";

impl Drop for PanicsOnDrop {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            std::panic::resume_unwind(Box::new(DROP_PANIC));
        }
    }
}

impl Message<PanicsOnDrop> for RuntimelessTestActor {
    type Reply = ();
    async fn handle(&mut self, _: PanicsOnDrop, _: &ActorRef<Self>) -> Self::Reply {}
}

/// The panic unwinds through the call, with its payload, instead of becoming
/// an error.
#[test]
fn test_panic_of_an_undelivered_message_reaches_the_caller() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let actor_ref = spawn_stalled(&runtime);
    for (name, call) in bounded_calls_with::<PanicsOnDrop>() {
        for in_runtime in [false, true] {
            let _context = in_runtime.then(|| runtime.enter());
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                call(&actor_ref, PanicsOnDrop, Duration::from_millis(50))
            }));
            match outcome {
                Err(payload) => assert_eq!(
                    payload.downcast_ref::<&str>(),
                    Some(&DROP_PANIC),
                    "{name}, in runtime: {in_runtime}"
                ),
                Ok(result) => panic!("{name}, in runtime: {in_runtime}: returned {result:?}"),
            }
        }
    }
}

#[derive(Clone, Default)]
struct LogBuffer(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for LogBuffer {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The call records its dead letter on the calling thread, where the caller's
/// span is entered.
#[test]
fn test_dead_letter_is_recorded_in_the_callers_span() {
    // Global, because the other tests of this binary record dead letters on
    // threads without a subscriber, and `tracing` caches for the whole process
    // whether a callsite has one (`blocking_scoped_subscriber_tests` covers a
    // scoped subscriber). Records of the other tests are not in a `caller` span.
    let log = LogBuffer::default();
    let writer = log.clone();
    tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .init();

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let actor_ref = spawn_stalled(&runtime);
    for (name, call) in BOUNDED_CALLS {
        for in_runtime in [false, true] {
            let _context = in_runtime.then(|| runtime.enter());
            let result = tracing::info_span!("caller", name, in_runtime)
                .in_scope(|| call(&actor_ref, Duration::from_millis(50)));
            assert!(
                matches!(result, Err(rsactor::Error::Timeout { .. })),
                "{name}: {result:?}"
            );

            let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
            let span = format!("caller{{name={name:?} in_runtime={in_runtime}}}");
            let dead_letters: Vec<_> = log
                .lines()
                .filter(|line| line.contains("Dead letter") && line.contains(&span))
                .collect();
            assert_eq!(dead_letters.len(), 1, "{span}: {log}");
            assert_eq!(dead_letters[0].matches("caller{").count(), 1, "{log}");
            assert!(
                dead_letters[0].contains("dead_letter.reason=timeout"),
                "{log}"
            );
        }
    }
}

// On a current_thread runtime, block_in_place is NOT available (it requires
// multi_thread). From a thread that may block, the blocking_* APIs wait on
// that thread without it. These tests pin that behaviour by invoking from
// `tokio::task::spawn_blocking` so that the test task yields and the runtime's
// sole thread is free to drive the actor.
// Calling the blocking_* APIs directly from `async fn` on a current_thread
// runtime panics when the call has to wait, and calling them via a synchronous
// `std::thread::spawn(...).join()` parks the single runtime thread while the
// actor needs it to make progress. This is a fundamental property of
// current_thread runtimes, not a regression.
// `timeout: None` is not covered here; from a `spawn_blocking` thread it uses
// tokio's `blocking_send` and `blocking_recv`.

#[tokio::test(flavor = "current_thread")]
async fn test_blocking_tell_with_timeout_on_current_thread_runtime() {
    let (actor_ref, handle) = spawn::<RuntimelessTestActor>(0);
    tokio::time::sleep(Duration::from_millis(50)).await;

    let actor_ref_clone = actor_ref.clone();
    tokio::task::spawn_blocking(move || {
        actor_ref_clone.blocking_tell(IncrementMsg(11), Some(Duration::from_secs(5)))
    })
    .await
    .expect("spawn_blocking task should not panic")
    .expect("blocking_tell with timeout on current_thread runtime should succeed");

    tokio::time::sleep(Duration::from_millis(50)).await;
    let counter = actor_ref
        .ask(GetCounterMsg)
        .await
        .expect("Failed to get counter");
    assert_eq!(counter, 11);

    actor_ref.stop().await;
    handle.await.expect("Actor task failed");
}

#[tokio::test(flavor = "current_thread")]
async fn test_blocking_ask_with_timeout_on_current_thread_runtime() {
    let (actor_ref, handle) = spawn::<RuntimelessTestActor>(13);
    tokio::time::sleep(Duration::from_millis(50)).await;

    let actor_ref_clone = actor_ref.clone();
    let val = tokio::task::spawn_blocking(move || {
        actor_ref_clone.blocking_ask(GetCounterMsg, Some(Duration::from_secs(5)))
    })
    .await
    .expect("spawn_blocking task should not panic")
    .expect("blocking_ask with timeout on current_thread runtime should succeed");
    assert_eq!(val, 13);

    actor_ref.stop().await;
    handle.await.expect("Actor task failed");
}
