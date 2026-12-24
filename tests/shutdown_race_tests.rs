// Copyright 2022 Jeff Kim <hiking90@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Races the send paths against `kill()` and checks that no message is leaked
//! and no caller is left waiting.
//!
//! A sender thread preempted between acquiring its mailbox slot and storing the
//! message can store it after the actor has stopped. `src/mailbox.rs` explains
//! how such a message is discarded, and its unit tests cover each interleaving
//! deterministically. These tests check the public send methods as a whole: they
//! run four times as many threads as there are cores, so that the scheduler
//! produces the preemption.
//!
//! Finding a race this way is a matter of time. Each test runs for one second by
//! default; CI also runs them in release mode for longer:
//!
//! ```text
//! RSACTOR_SHUTDOWN_RACE_SECS=20 cargo test --release --test shutdown_race_tests
//! ```

use futures::StreamExt;
use rsactor::{message_handlers, spawn_with_options, Actor, ActorRef, Error, SpawnOptions};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How long a caller may take to return once the actor has stopped. Generous,
/// because the threads compete for the cores; a passing run never waits for it.
const LIMIT: Duration = Duration::from_secs(10);

/// Senders per actor.
const SENDERS: usize = 4;

struct Target;

impl Actor for Target {
    type Args = ();
    type Error = std::convert::Infallible;
    type IdleEvent = ();

    async fn on_start(_: (), _: &ActorRef<Self>) -> Result<Self, Self::Error> {
        Ok(Target)
    }
}

/// A message that is alive as long as its clone of the token.
struct Tracked(#[allow(dead_code)] Arc<()>);

#[message_handlers]
impl Target {
    #[handler]
    async fn tracked(&mut self, _: Tracked, _: &ActorRef<Self>) -> u32 {
        1
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum SendPath {
    Tell,
    Ask,
    BlockingTell,
    BlockingAsk,
    TellPriority,
    AskPriority,
    SubscribeIdle,
}

/// What the tasks and threads of one test share.
#[derive(Clone)]
struct Shared {
    path: SendPath,
    /// Cloned into every message; the clones left at the end are leaks.
    token: Arc<()>,
    /// Set when a caller exceeded [`LIMIT`]; ends the test early.
    hung: Arc<AtomicBool>,
}

impl Shared {
    fn message(&self) -> Tracked {
        Tracked(Arc::clone(&self.token))
    }

    /// Sends until the actor refuses. Returns whether to go on.
    async fn send(&self, actor: &ActorRef<Target>) -> bool {
        match self.path {
            SendPath::Tell => actor.tell(self.message()).await.is_ok(),
            SendPath::Ask => {
                // More messages per wake-up, so more chances to be preempted.
                let burst = (0..64).map(|_| actor.ask(self.message()));
                let replies = futures::future::join_all(burst).await;
                replies.iter().all(|reply| reply.is_ok())
            }
            SendPath::BlockingTell => actor.blocking_tell(self.message(), None).is_ok(),
            SendPath::BlockingAsk => unreachable!("sent from plain threads"),
            SendPath::TellPriority => actor.tell_priority(self.message(), LIMIT).await.is_ok(),
            SendPath::AskPriority => match actor.ask_priority(self.message(), LIMIT).await {
                Ok(_) => true,
                Err(error) => {
                    // The timeout is mandatory, so a lost reply shows up as one.
                    if matches!(error, Error::Timeout { .. }) {
                        self.hung.store(true, Ordering::Relaxed);
                    }
                    false
                }
            },
            SendPath::SubscribeIdle => {
                // The stream holds a reference to its own actor, like one that
                // sends to the actor. Only this makes a stranded stream a leak.
                let owned = (actor.clone(), self.message());
                let stream = futures::stream::pending::<()>().map(move |()| {
                    let _ = &owned;
                });
                match actor.subscribe_idle(stream) {
                    Ok(()) => true,
                    Err(rejected) => {
                        let full = rejected.error.is_retryable();
                        drop(rejected);
                        // Lets the actor run, which has to make room.
                        tokio::task::yield_now().await;
                        full
                    }
                }
            }
        }
    }

    /// Spawns one actor, lets the senders loose on it, kills it, and waits for
    /// every sender to return.
    async fn round(&self, delay: u32) {
        let options = SpawnOptions::new()
            .mailbox_capacity(4096)
            .with_priority()
            .with_idle();
        let (actor, stopped) = spawn_with_options::<Target>((), options);

        let mut senders = Vec::new();
        for _ in 0..SENDERS {
            let (shared, actor) = (self.clone(), actor.clone());
            let (done_tx, done_rx) = tokio::sync::oneshot::channel();
            if self.path == SendPath::BlockingAsk {
                // Outside the runtime, where `blocking_ask` blocks its thread.
                std::thread::spawn(move || {
                    while actor.blocking_ask(shared.message(), None).is_ok() {}
                    let _ = done_tx.send(());
                });
            } else {
                tokio::spawn(async move {
                    while shared.send(&actor).await {}
                    let _ = done_tx.send(());
                });
            }
            senders.push(done_rx);
        }

        if self.path == SendPath::BlockingAsk {
            // The threads take a while to start.
            tokio::time::sleep(Duration::from_micros(delay.into())).await;
        } else {
            for _ in 0..delay * 40 {
                std::hint::spin_loop();
            }
        }
        actor.kill();
        stopped.await.expect("the actor task must not panic");
        for done in senders {
            match tokio::time::timeout(LIMIT, done).await {
                Ok(Ok(())) => {}
                // The sender dropped `done_tx` without sending: it panicked.
                Ok(Err(_)) => panic!("{:?}: a sender ended without reporting", self.path),
                Err(_) => self.hung.store(true, Ordering::Relaxed),
            }
        }
    }
}

fn race(path: SendPath) {
    // Each test wants all cores for itself.
    static SERIAL: Mutex<()> = Mutex::new(());
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);

    let secs = std::env::var("RSACTOR_SHUTDOWN_RACE_SECS").map_or(1, |secs| {
        secs.parse()
            .expect("RSACTOR_SHUTDOWN_RACE_SECS must be a number of seconds")
    });
    let shared = Shared {
        path,
        token: Arc::new(()),
        hung: Arc::new(AtomicBool::new(false)),
    };
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(cores * 4)
        .enable_all()
        .build()
        .unwrap();

    let rounds = runtime.block_on(async {
        let end = Instant::now() + Duration::from_secs(secs);
        let drivers = (0..cores as u32).map(|driver| {
            let shared = shared.clone();
            tokio::spawn(async move {
                let mut rounds = 0u32;
                while Instant::now() < end && !shared.hung.load(Ordering::Relaxed) {
                    rounds += 1;
                    // Kills at varying points of the senders' progress.
                    shared
                        .round(rounds.wrapping_mul(7).wrapping_add(driver) % 97)
                        .await;
                }
                rounds
            })
        });
        let rounds = futures::future::join_all(drivers).await;
        rounds
            .into_iter()
            .map(|rounds| rounds.unwrap())
            .sum::<u32>()
    });
    // Drops every task, so that only a leaked channel can still own a message.
    drop(runtime);

    println!("{path:?}: {rounds} actors stopped");
    assert!(
        !shared.hung.load(Ordering::Relaxed),
        "{path:?}: a caller was still waiting {LIMIT:?} after its actor stopped \
         ({rounds} actors stopped)"
    );
    assert_eq!(
        Arc::strong_count(&shared.token) - 1,
        0,
        "{path:?}: messages were leaked ({rounds} actors stopped)"
    );
}

#[test]
fn tell_racing_shutdown_leaks_nothing() {
    race(SendPath::Tell);
}

#[test]
fn ask_racing_shutdown_leaks_nothing_and_returns() {
    race(SendPath::Ask);
}

#[test]
fn blocking_tell_racing_shutdown_leaks_nothing() {
    race(SendPath::BlockingTell);
}

#[test]
fn blocking_ask_racing_shutdown_leaks_nothing_and_returns() {
    race(SendPath::BlockingAsk);
}

#[test]
fn tell_priority_racing_shutdown_leaks_nothing() {
    race(SendPath::TellPriority);
}

#[test]
fn ask_priority_racing_shutdown_leaks_nothing_and_returns() {
    race(SendPath::AskPriority);
}

#[test]
fn subscribe_idle_racing_shutdown_leaks_nothing() {
    race(SendPath::SubscribeIdle);
}
