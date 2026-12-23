// Fixture: types of which not even the name is known, next to types that are
// known. Every case sits in its own module. Not compiled.
pub struct Flush;
#[derive(Clone)]
pub struct Config;
pub struct Accepted;

pub mod proto {
    pub mod v1 {
        include!(concat!(env!("OUT_DIR"), "/v1.rs"));
    }
    pub mod v2 {
        include!(concat!(env!("OUT_DIR"), "/v2.rs"));
    }
}

// `Conn` is another type under each `cfg`. Its handler may be that of any
// message, but it is no evidence that the actor takes one.
pub mod listener {
    use crate::{Accepted, Config, Flush};
    use rsactor::{message_handlers, Actor, ActorRef};
    use std::sync::Arc;

    #[cfg(unix)]
    use std::os::unix::net::UnixStream as Conn;
    #[cfg(windows)]
    use std::os::windows::io::OwnedSocket as Conn;

    #[derive(Actor)]
    pub struct Listener;

    #[message_handlers]
    impl Listener {
        #[handler]
        async fn conn(&mut self, _m: Conn, _: &ActorRef<Self>) -> Accepted {
            todo!()
        }
        #[handler]
        async fn config(&mut self, _m: Arc<Config>, _: &ActorRef<Self>) -> u32 {
            0
        }
        #[handler]
        async fn flush(&mut self, _m: Flush, _: &ActorRef<Self>) -> u64 {
            0
        }
    }

    pub struct Admin {
        listener: ActorRef<Listener>,
        config: Arc<Config>,
    }

    impl Admin {
        // The `T` inside is taken for the message, as README.md says.
        pub async fn misjudged(&self) {
            let config = &self.config;
            self.listener.ask((*config).clone()).await.ok();
        }
        pub async fn flush(&self) {
            self.listener.ask(Flush).await.ok();
        }
    }
}

// The same if only the container is known. `Vec<T>` is every `Vec`.
pub mod containers {
    use crate::{Accepted, Config, Flush};
    use rsactor::{message_handlers, Actor, ActorRef, Message};
    use std::sync::Arc;

    #[cfg(unix)]
    use crate::Config as Settings;
    #[cfg(windows)]
    use crate::Flush as Settings;

    pub trait Stage: Send + 'static {
        type Input: Send + 'static;
    }
    pub struct Fast;
    impl Stage for Fast {
        type Input = Config;
    }

    #[derive(Actor)]
    pub struct Store;

    #[message_handlers]
    impl Store {
        #[handler]
        async fn settings(&mut self, _m: Arc<Settings>, _: &ActorRef<Self>) -> Accepted {
            todo!()
        }
    }

    impl<T: Send + 'static> Message<Vec<T>> for Store {
        type Reply = u32;
        async fn handle(&mut self, _m: Vec<T>, _: &ActorRef<Self>) -> u32 {
            0
        }
    }

    #[derive(Actor)]
    pub struct Runner<S: Stage>(S);

    impl<S: Stage> Message<Box<S::Input>> for Runner<S> {
        type Reply = Accepted;
        async fn handle(&mut self, _m: Box<S::Input>, _: &ActorRef<Self>) -> Accepted {
            todo!()
        }
    }

    pub async fn shared(s: &ActorRef<Store>, config: Arc<Config>) {
        s.ask(config).await.ok();
    }

    pub async fn input(r: &ActorRef<Runner<Fast>>, config: Box<Config>) {
        r.ask(config).await.ok();
    }

    pub async fn every_vec(s: &ActorRef<Store>, all: Vec<Flush>) {
        s.ask(all).await.ok();
    }
}

// Either `PlaceOrder` may be the other one under a new name, but an actor has
// one handler for a type.
pub mod versions {
    use crate::proto::{v1, v2};
    use rsactor::{message_handlers, Actor, ActorRef};

    #[derive(Actor)]
    pub struct Desk;

    #[message_handlers]
    impl Desk {
        #[handler]
        async fn old(&mut self, _m: v1::PlaceOrder, _: &ActorRef<Self>) -> u32 {
            0
        }
        #[handler]
        async fn new(&mut self, _m: v2::PlaceOrder, _: &ActorRef<Self>) -> u64 {
            0
        }
    }

    pub async fn place(d: &ActorRef<Desk>, old: v1::PlaceOrder, new: v2::PlaceOrder) {
        d.ask(old).await.ok();
        d.ask(new).await.ok();
    }
}

// Both handlers may be for the one `Shutdown`, each under its `cfg`.
pub mod per_cfg {
    use crate::proto::{v1, v2};
    use rsactor::{message_handlers, Actor, ActorRef};

    #[derive(Actor)]
    pub struct Desk;

    #[message_handlers]
    impl Desk {
        #[cfg(unix)]
        #[handler]
        async fn stop(&mut self, _m: v1::Shutdown, _: &ActorRef<Self>) -> u32 {
            0
        }
        #[cfg(not(unix))]
        #[handler]
        async fn stop(&mut self, _m: v2::Shutdown, _: &ActorRef<Self>) -> u64 {
            0
        }
    }

    pub async fn stop(d: &ActorRef<Desk>, m: v1::Shutdown) {
        d.ask(m).await.ok();
    }
}

// No actor is known to handle `Config` itself.
pub mod unknown_receiver {
    pub async fn go() {
        client().tell(crate::Config).await.ok();
    }
}

// `Worker` takes any `Stage`, so `Router { .. }` may be the `Args` of one.
pub mod spawns {
    use crate::Flush;
    use rsactor::{message_handlers, Actor, ActorRef};

    pub trait Stage: Send + 'static {}

    pub struct Worker<S>(S);

    impl<S: Stage> Actor for Worker<S> {
        type Args = S;
        type Error = rsactor::Error;
        async fn on_start(stage: S, _: &ActorRef<Self>) -> Result<Self, Self::Error> {
            Ok(Worker(stage))
        }
    }

    #[derive(Actor)]
    pub struct Router {
        id: u32,
    }

    #[message_handlers]
    impl Router {
        #[handler]
        async fn flush(&mut self, _m: Flush, _: &ActorRef<Self>) {}
    }

    pub async fn literal() {
        let (r, _h) = rsactor::spawn(Router { id: 1 });
        r.tell(Flush).await.ok();
    }

    pub async fn turbofish() {
        let (r, _h) = rsactor::spawn::<Router>(Router { id: 1 });
        r.tell(Flush).await.ok();
    }
}
