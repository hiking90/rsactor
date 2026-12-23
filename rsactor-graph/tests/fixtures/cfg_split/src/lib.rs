// Fixture: `cfg` alternatives of one module, type and function. `cfg` is not
// evaluated, so both sides count. Not compiled.
use rsactor::{message_handlers, Actor, ActorRef};

pub struct Rescan;
pub struct Poll;

#[cfg(unix)]
mod watcher {
    use super::*;

    #[derive(Actor)]
    pub struct Watcher;

    #[message_handlers]
    impl Watcher {
        #[handler]
        async fn rescan(&mut self, _m: Rescan, _: &ActorRef<Self>) {}
        #[handler]
        async fn poll(&mut self, _m: Poll, _: &ActorRef<Self>) {}
    }
}

#[cfg(not(unix))]
mod watcher {
    use super::*;

    #[derive(Actor)]
    pub struct Watcher;

    #[message_handlers]
    impl Watcher {
        #[handler]
        async fn poll(&mut self, _m: Poll, _: &ActorRef<Self>) {}
    }
}

pub use watcher::Watcher;

#[cfg(unix)]
pub async fn kick(w: ActorRef<Watcher>) {
    w.tell(Rescan).await.ok();
}

#[derive(Actor)]
pub struct A;

#[derive(Actor)]
pub struct B;

#[cfg(unix)]
#[derive(Actor)]
pub struct Split {
    a: ActorRef<A>,
}

#[cfg(not(unix))]
#[derive(Actor)]
pub struct Split {
    b: ActorRef<B>,
}

#[cfg(unix)]
fn connect() -> ActorRef<A> {
    todo!()
}

#[cfg(not(unix))]
fn connect() -> ActorRef<Watcher> {
    todo!()
}

// The two signatures disagree: neither may win.
pub async fn either() {
    connect().tell(Rescan).await.ok();
}

pub struct Dump;

#[cfg(feature = "debug")]
#[message_handlers]
impl A {
    #[handler]
    async fn dump(&mut self, _m: Dump, _: &ActorRef<Self>) {}
}

// Compiled into debug builds too, not only into tests.
#[cfg(all(unix, any(debug_assertions, test, feature = "mock")))]
#[derive(Actor)]
pub struct Probe;
