// Copyright 2022 Jeff Kim <hiking90@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! A `blocking_*` call with a timeout records its dead letter on the calling
//! thread, so a subscriber installed for that thread with
//! [`tracing::subscriber::with_default`] receives it.
//!
//! This is the only test of its binary, and nothing else here may record a
//! dead letter. `tracing` caches for the whole process whether any subscriber
//! is interested in a callsite; a dead letter recorded first on a thread
//! without a subscriber would make the scoped one miss an event.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use rsactor::{spawn_with_options, Actor, ActorRef, Message, SpawnOptions};

struct StalledActor;

impl Actor for StalledActor {
    type Args = ();
    type Error = std::convert::Infallible;
    type IdleEvent = ();

    async fn on_start(_: (), _: &ActorRef<Self>) -> Result<Self, Self::Error> {
        Ok(StalledActor)
    }
}

/// Never returns.
struct Stall;

impl Message<Stall> for StalledActor {
    type Reply = ();
    async fn handle(&mut self, _: Stall, _: &ActorRef<Self>) -> Self::Reply {
        std::future::pending().await
    }
}

struct Ping;

impl Message<Ping> for StalledActor {
    type Reply = ();
    async fn handle(&mut self, _: Ping, _: &ActorRef<Self>) -> Self::Reply {}
}

#[derive(Clone, Default)]
struct LogBuffer(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for LogBuffer {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

type BoundedCall = fn(&ActorRef<StalledActor>, Duration) -> rsactor::Result<()>;

const BOUNDED_CALLS: [(&str, BoundedCall); 4] = [
    ("blocking_tell", |actor_ref, timeout| {
        actor_ref.blocking_tell(Ping, Some(timeout))
    }),
    ("blocking_ask", |actor_ref, timeout| {
        actor_ref.blocking_ask(Ping, Some(timeout))
    }),
    ("blocking_tell_priority", |actor_ref, timeout| {
        actor_ref.blocking_tell_priority(Ping, timeout)
    }),
    ("blocking_ask_priority", |actor_ref, timeout| {
        actor_ref.blocking_ask_priority(Ping, timeout)
    }),
];

#[test]
fn test_scoped_subscriber_receives_the_dead_letter_of_a_call_outside_a_runtime() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    // The actor stays in its handler with both of its queues full.
    let actor_ref = runtime.block_on(async {
        let opts = SpawnOptions::new().mailbox_capacity(1).with_priority();
        let (actor_ref, _handle) = spawn_with_options::<StalledActor>((), opts);
        actor_ref.tell(Stall).await.unwrap();
        // Admitted once the actor has taken the first message.
        actor_ref.tell(Ping).await.unwrap();
        actor_ref
            .blocking_tell_priority(Ping, Duration::ZERO)
            .unwrap();
        actor_ref
    });

    let log = LogBuffer::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    // This thread is in no runtime.
    tracing::subscriber::with_default(subscriber, || {
        for (name, call) in BOUNDED_CALLS {
            let result = tracing::info_span!("caller", name)
                .in_scope(|| call(&actor_ref, Duration::from_millis(50)));
            assert!(
                matches!(result, Err(rsactor::Error::Timeout { .. })),
                "{name}: {result:?}"
            );
        }
    });

    let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    for (name, _) in BOUNDED_CALLS {
        let span = format!("caller{{name={name:?}}}");
        let dead_letters = log
            .lines()
            .filter(|line| line.contains("Dead letter") && line.contains(&span))
            .count();
        assert_eq!(dead_letters, 1, "{span}: {log}");
    }
}
