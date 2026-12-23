// `#[handler]` recognizes a `Result` return type that a `macro_rules!` macro
// passes on as a `$ret:ty` fragment, and logs the error of a `tell`.
//
// In its own binary, with one test: tracing caches per event whether anyone
// wants it, so a test on another thread that logs a handler error without a
// subscriber could switch the event off for this one.

// `handlers_returning!` parenthesizes a return type on purpose.
#![allow(unused_parens)]

use rsactor::{message_handlers, spawn, Actor, ActorRef};
use std::fmt;
use std::sync::atomic::{AtomicU32, Ordering};

/// Counts how often it is formatted, which happens once per logged error.
struct CountedError(&'static AtomicU32);

impl fmt::Display for CountedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fetch_add(1, Ordering::SeqCst);
        f.write_str("counted error")
    }
}

#[derive(Actor)]
struct MacroReturnActor;

struct FragmentMessage(&'static AtomicU32);
struct ParenthesizedMessage(&'static AtomicU32);

macro_rules! handlers_returning {
    ($ret:ty) => {
        #[message_handlers]
        impl MacroReturnActor {
            #[handler]
            async fn handle_fragment(&mut self, msg: FragmentMessage, _: &ActorRef<Self>) -> $ret {
                Err(CountedError(msg.0))
            }

            #[handler]
            async fn handle_parenthesized(
                &mut self,
                msg: ParenthesizedMessage,
                _: &ActorRef<Self>,
            ) -> ($ret) {
                Err(CountedError(msg.0))
            }
        }
    };
}

handlers_returning!(Result<(), CountedError>);

#[tokio::test]
async fn result_passed_as_a_macro_fragment_is_auto_detected() {
    static FRAGMENT: AtomicU32 = AtomicU32::new(0);
    static PARENTHESIZED: AtomicU32 = AtomicU32::new(0);

    let _guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_writer(std::io::sink)
            .finish(),
    );
    let (actor_ref, handle) = spawn::<MacroReturnActor>(MacroReturnActor);

    actor_ref.tell(FragmentMessage(&FRAGMENT)).await.unwrap();
    actor_ref
        .tell(ParenthesizedMessage(&PARENTHESIZED))
        .await
        .unwrap();
    actor_ref.stop().await;
    assert!(handle.await.unwrap().is_completed());

    assert_eq!(FRAGMENT.load(Ordering::SeqCst), 1);
    assert_eq!(PARENTHESIZED.load(Ordering::SeqCst), 1);
}
