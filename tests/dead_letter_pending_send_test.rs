// Copyright 2022 Jeff Kim <hiking90@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Isolated test for the dead letter of a send that is waiting for mailbox
//! admission when the actor stops.
//!
//! This test runs in its own binary (separate process), so that no other test
//! adds to the process-wide dead letter counter and the count can be asserted
//! exactly.

mod common;

use common::{kill_and_release, Gate};
use rsactor::{Actor, ActorRef};
use std::time::Duration;

#[tokio::test]
async fn test_dead_letter_timeout_while_stopping() {
    // Test: a timed send waiting for mailbox admission when the actor stops,
    // well before its deadline. The runtime closes the mailbox before draining
    // it (`discard_queued_messages`), so the waiting send is never admitted:
    // it fails with `Error::Send` and records an ActorStopped dead letter.
    let initial = rsactor::dead_letter_count();

    #[derive(Actor)]
    struct RaceActor {
        gate: Gate,
    }

    struct RacePing;

    #[rsactor::message_handlers]
    impl RaceActor {
        #[handler]
        async fn handle(&mut self, _: RacePing, _: &ActorRef<Self>) {
            self.gate.pass().await;
        }
    }

    let gate = Gate::default();
    let (actor_ref, handle) =
        rsactor::spawn_with_mailbox_capacity::<RaceActor>(RaceActor { gate: gate.clone() }, 1);

    // Occupy the handler, then fill the single mailbox slot so the timed send
    // below has to wait for admission.
    actor_ref.tell(RacePing).await.unwrap();
    gate.wait_started().await;
    actor_ref.tell(RacePing).await.unwrap();

    let actor_clone = actor_ref.clone();
    let timeout_handle = tokio::spawn(async move {
        actor_clone
            .tell_with_timeout(RacePing, Duration::from_secs(30))
            .await
    });

    // Give the timed send a chance to start waiting. Not required for the
    // assertions: a send issued after the mailbox closed fails the same way.
    tokio::time::sleep(Duration::from_millis(10)).await;

    // `stop()` would queue behind the full mailbox; kill() uses its own channel.
    kill_and_release(&actor_ref, handle, &gate).await;

    let result = timeout_handle.await.unwrap();
    assert!(
        matches!(result, Err(rsactor::Error::Send { .. })),
        "expected Send error from the closed mailbox, got {result:?}"
    );
    // The `RacePing` in the mailbox slot is one dead letter
    // (`DiscardedAtShutdown`), the pending send is another.
    assert_eq!(
        rsactor::dead_letter_count() - initial,
        2,
        "the queued message and the pending send are one dead letter each"
    );
}
