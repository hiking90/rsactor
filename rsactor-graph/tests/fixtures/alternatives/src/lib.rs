// Fixture: one name with several declarations, each under a `cfg`. Every case
// sits in its own module. Not compiled.
use rsactor::{message_handlers, Actor, ActorRef};

pub struct Job;

#[derive(Actor)]
pub struct Router;

#[derive(Actor)]
pub struct Cache;

#[message_handlers]
impl Router {
    #[handler]
    async fn job(&mut self, _m: Job, _: &ActorRef<Self>) {}
}

#[message_handlers]
impl Cache {
    #[handler]
    async fn job(&mut self, _m: Job, _: &ActorRef<Self>) {}
}

pub mod mock {
    #[derive(rsactor::Actor)]
    pub struct Store;
    impl Store {
        pub fn router() -> rsactor::ActorRef<crate::Router> {
            todo!()
        }
        pub fn backend() -> rsactor::ActorRef<crate::Router> {
            todo!()
        }
    }
}

pub mod real {
    #[derive(rsactor::Actor)]
    pub struct Store;
    impl Store {
        pub fn router() -> rsactor::ActorRef<crate::Router> {
            todo!()
        }
        pub fn backend() -> rsactor::ActorRef<crate::Cache> {
            todo!()
        }
    }
}

// Which `Store` it is depends on the feature.
pub mod imports {
    #[cfg(feature = "mock")]
    use crate::mock::Store;
    #[cfg(not(feature = "mock"))]
    use crate::real::Store;
    use crate::Job;
    use rsactor::{spawn, ActorRef};

    pub fn start() {
        let _ = spawn::<Store>(Store);
    }

    pub async fn both_agree() {
        Store::router().tell(Job).await.ok();
    }

    pub async fn they_differ() {
        Store::backend().tell(Job).await.ok();
    }

    pub async fn received(s: ActorRef<Store>) {
        s.tell(Job).await.ok();
    }
}

pub mod globs {
    #[cfg(feature = "mock")]
    use crate::mock::*;
    #[cfg(not(feature = "mock"))]
    use crate::real::*;
    use rsactor::spawn;

    pub fn start() {
        let _ = spawn::<Store>(Store);
    }
}

pub mod block_imports {
    use rsactor::spawn;

    pub fn start() {
        #[cfg(feature = "mock")]
        use crate::mock::Store;
        #[cfg(not(feature = "mock"))]
        use crate::real::Store;
        let _ = spawn::<Store>(Store);
    }
}

// The outer `Store` is there when the block's own is not.
pub mod outer_scope {
    use crate::real::Store;
    use rsactor::spawn;

    pub fn start() {
        #[cfg(feature = "mock")]
        use crate::mock::Store;
        let _ = spawn::<Store>(Store);
    }

    // Without a `cfg` the inner one hides it.
    pub fn hidden() {
        use crate::mock::Store;
        let _ = spawn::<Store>(Store);
    }
}

// Code inside one alternative of a module sees that alternative only.
pub mod modules {
    use crate::Job;

    #[cfg(unix)]
    pub mod sys {
        use crate::{Job, Router};
        use rsactor::ActorRef;

        pub struct Conn {
            pub peer: ActorRef<Router>,
        }
        pub fn connect() -> ActorRef<Router> {
            todo!()
        }
        pub fn shared() -> ActorRef<Router> {
            todo!()
        }
        pub async fn inside(c: Conn) {
            connect().tell(Job).await.ok();
            c.peer.tell(Job).await.ok();
        }

        pub use crate::Router as Backend;

        // The path goes through `sys` again: this one.
        pub mod link {
            use crate::modules::sys::Backend;

            pub async fn go(b: rsactor::ActorRef<Backend>) {
                b.tell(crate::Job).await.ok();
            }
        }
    }

    #[cfg(not(unix))]
    pub mod sys {
        use crate::{Cache, Router};
        use rsactor::ActorRef;

        pub use crate::Cache as Backend;

        pub struct Conn {
            pub peer: ActorRef<Cache>,
        }
        pub fn connect() -> ActorRef<Cache> {
            todo!()
        }
        pub fn shared() -> ActorRef<Router> {
            todo!()
        }
    }

    pub async fn they_differ() {
        sys::connect().tell(Job).await.ok();
    }

    pub async fn both_agree() {
        sys::shared().tell(Job).await.ok();
    }

    pub async fn through_a_field(c: sys::Conn) {
        c.peer.tell(Job).await.ok();
    }
}

// One alternative has the name, the other has nothing of that kind.
pub mod one_sided {
    #[cfg(unix)]
    mod imp {
        #[derive(rsactor::Actor)]
        pub struct Watcher;
    }
    #[cfg(not(unix))]
    mod imp {
        pub fn unsupported() {}
    }

    #[cfg(unix)]
    pub fn start() {
        let _ = rsactor::spawn::<imp::Watcher>(imp::Watcher);
    }
}

pub mod aliases {
    use crate::{Cache, Job, Router};
    use rsactor::ActorRef;

    #[cfg(unix)]
    pub type Backend = Router;
    #[cfg(not(unix))]
    pub type Backend = Cache;

    #[cfg(unix)]
    pub type Same = Router;
    #[cfg(not(unix))]
    pub type Same = crate::Router;

    pub async fn they_differ(b: ActorRef<Backend>) {
        b.tell(Job).await.ok();
    }

    pub async fn both_agree(b: ActorRef<Same>) {
        b.tell(Job).await.ok();
    }
}

pub mod bindings {
    use crate::{Cache, Job, Router};
    use rsactor::ActorRef;

    pub async fn lets(tls: ActorRef<Router>, tcp: ActorRef<Cache>) {
        #[cfg(feature = "tls")]
        let link = tls;
        #[cfg(not(feature = "tls"))]
        let link = tcp;
        link.tell(Job).await.ok();
    }

    pub async fn same_type(a: ActorRef<Router>, b: ActorRef<Router>) {
        #[cfg(feature = "a")]
        let link = a;
        #[cfg(not(feature = "a"))]
        let link = b;
        link.tell(Job).await.ok();
    }

    pub async fn params(
        #[cfg(unix)] link: ActorRef<Router>,
        #[cfg(not(unix))] link: ActorRef<Cache>,
    ) {
        link.tell(Job).await.ok();
    }

    pub async fn block_value(tls: ActorRef<Router>, tcp: ActorRef<Cache>) {
        let link = {
            #[cfg(feature = "tls")]
            {
                tls
            }
            #[cfg(not(feature = "tls"))]
            {
                tcp
            }
        };
        link.tell(Job).await.ok();
    }

    pub async fn block_with_a_log(r: ActorRef<Router>) {
        let link = {
            #[cfg(feature = "log")]
            {
                println!("connected");
            }
            r
        };
        link.tell(Job).await.ok();
    }
}

pub mod fields {
    use crate::{Cache, Job, Router};
    use rsactor::ActorRef;

    pub struct Client {
        #[cfg(unix)]
        r: ActorRef<Router>,
        #[cfg(not(unix))]
        r: ActorRef<Cache>,
        both: ActorRef<Router>,
    }

    impl Client {
        pub async fn field(&self) {
            self.r.tell(Job).await.ok();
        }
        pub async fn other(&self) {
            self.both.tell(Job).await.ok();
        }
    }

    #[cfg(unix)]
    pub struct Link {
        r: ActorRef<Router>,
    }
    #[cfg(not(unix))]
    pub struct Link {
        r: ActorRef<Cache>,
    }

    pub async fn strukt(l: Link) {
        l.r.tell(Job).await.ok();
    }

    pub async fn pattern(l: Link) {
        let Link { r } = l;
        r.tell(Job).await.ok();
    }

    // `.0` is the first field that is there.
    pub struct Pair(
        #[cfg(unix)] ActorRef<Router>,
        ActorRef<Cache>,
    );

    pub async fn position(p: Pair) {
        p.0.tell(Job).await.ok();
    }
}

// `Self::Args` is the one of the impl the function is in.
pub mod args {
    use crate::{Cache, Job, Router};
    use rsactor::{Actor, ActorRef};

    pub struct Hub;

    #[cfg(feature = "db")]
    impl Actor for Hub {
        type Args = ActorRef<Router>;
        type Error = ();
        type IdleEvent = ();
        async fn on_start(args: Self::Args, _: &ActorRef<Self>) -> Result<Self, ()> {
            args.tell(Job).await.ok();
            Ok(Hub)
        }
    }

    #[cfg(not(feature = "db"))]
    impl Actor for Hub {
        type Args = ActorRef<Cache>;
        type Error = ();
        type IdleEvent = ();
        async fn on_start(_: Self::Args, _: &ActorRef<Self>) -> Result<Self, ()> {
            Ok(Hub)
        }
    }

    // Another trait's `Args` says nothing about the actor's.
    pub trait Stage {
        type Args;
        fn feed(a: Self::Args, r: ActorRef<Router>);
    }

    impl Stage for Cache {
        type Args = Job;
        fn feed(a: Self::Args, r: ActorRef<Router>) {
            r.blocking_tell(a, None).ok();
        }
    }
}

// Two impls of one type that differ in an argument only.
pub mod arguments {
    use crate::{Cache, Job, Router};
    use rsactor::{Actor, ActorRef};

    pub struct Handle<A: Actor> {
        pub r: ActorRef<A>,
    }

    impl Handle<Router> {
        pub fn dup(&self) -> Handle<Router> {
            todo!()
        }
    }

    impl Handle<Cache> {
        pub fn dup(&self) -> Handle<Cache> {
            todo!()
        }
    }

    pub async fn methods(h: Handle<Cache>) {
        h.dup().r.tell(Job).await.ok();
    }

    pub async fn differing_branches(a: Handle<Router>, b: Handle<Cache>) {
        let h = if rand() { a } else { b };
        h.r.tell(Job).await.ok();
    }

    pub async fn one_branch_shows_more(a: Handle<Router>, r: ActorRef<Router>) {
        let h = if rand() { Handle { r } } else { a };
        h.r.tell(Job).await.ok();
    }
}

// Every name leads to two others, and the last ones back to the first.
pub mod layers {
    pub mod l0 {
        #[cfg(a)]
        pub use super::l1::One as Two;
        #[cfg(not(a))]
        pub use super::l1::Two;
        #[cfg(a)]
        pub use super::l1::Two as One;
        #[cfg(not(a))]
        pub use super::l1::One;
    }
    pub mod l1 {
        #[cfg(b)]
        pub use super::l2::One as Two;
        #[cfg(not(b))]
        pub use super::l2::Two;
        #[cfg(b)]
        pub use super::l2::Two as One;
        #[cfg(not(b))]
        pub use super::l2::One;
    }
    pub mod l2 {
        #[cfg(c)]
        pub use super::l0::{One, Two};
        #[cfg(not(c))]
        pub use crate::{Cache as Two, Router as One};
    }

    #[cfg(d)]
    pub type Loop = Pool;
    #[cfg(not(d))]
    pub type Loop = crate::Router;
    #[cfg(d)]
    pub type Pool = crate::Router;
    #[cfg(not(d))]
    pub type Pool = Loop;

    pub async fn go(r: rsactor::ActorRef<l0::One>, p: rsactor::ActorRef<Loop>) {
        r.tell(crate::Job).await.ok();
        p.tell(crate::Job).await.ok();
    }
}

// Two modules that import from each other, but never under the same `cfg`.
pub mod mutual {
    pub mod a {
        #[cfg(x)]
        pub use super::b::Peer;
        #[cfg(not(x))]
        pub use crate::Router as Peer;
    }
    pub mod b {
        #[cfg(x)]
        pub use crate::Router as Peer;
        #[cfg(not(x))]
        pub use super::a::Peer;
    }

    pub async fn go(a: rsactor::ActorRef<a::Peer>, b: rsactor::ActorRef<b::Peer>) {
        a.tell(crate::Job).await.ok();
        b.tell(crate::Job).await.ok();
    }
}

// Sixteen layers in a ring: 65,536 ways around it, and none leads anywhere.
#[rustfmt::skip]
pub mod ring {
    pub mod r00 { #[cfg(a)] pub use super::r01::{A as B, B as A}; #[cfg(not(a))] pub use super::r01::{A, B}; }
    pub mod r01 { #[cfg(a)] pub use super::r02::{A as B, B as A}; #[cfg(not(a))] pub use super::r02::{A, B}; }
    pub mod r02 { #[cfg(a)] pub use super::r03::{A as B, B as A}; #[cfg(not(a))] pub use super::r03::{A, B}; }
    pub mod r03 { #[cfg(a)] pub use super::r04::{A as B, B as A}; #[cfg(not(a))] pub use super::r04::{A, B}; }
    pub mod r04 { #[cfg(a)] pub use super::r05::{A as B, B as A}; #[cfg(not(a))] pub use super::r05::{A, B}; }
    pub mod r05 { #[cfg(a)] pub use super::r06::{A as B, B as A}; #[cfg(not(a))] pub use super::r06::{A, B}; }
    pub mod r06 { #[cfg(a)] pub use super::r07::{A as B, B as A}; #[cfg(not(a))] pub use super::r07::{A, B}; }
    pub mod r07 { #[cfg(a)] pub use super::r08::{A as B, B as A}; #[cfg(not(a))] pub use super::r08::{A, B}; }
    pub mod r08 { #[cfg(a)] pub use super::r09::{A as B, B as A}; #[cfg(not(a))] pub use super::r09::{A, B}; }
    pub mod r09 { #[cfg(a)] pub use super::r10::{A as B, B as A}; #[cfg(not(a))] pub use super::r10::{A, B}; }
    pub mod r10 { #[cfg(a)] pub use super::r11::{A as B, B as A}; #[cfg(not(a))] pub use super::r11::{A, B}; }
    pub mod r11 { #[cfg(a)] pub use super::r12::{A as B, B as A}; #[cfg(not(a))] pub use super::r12::{A, B}; }
    pub mod r12 { #[cfg(a)] pub use super::r13::{A as B, B as A}; #[cfg(not(a))] pub use super::r13::{A, B}; }
    pub mod r13 { #[cfg(a)] pub use super::r14::{A as B, B as A}; #[cfg(not(a))] pub use super::r14::{A, B}; }
    pub mod r14 { #[cfg(a)] pub use super::r15::{A as B, B as A}; #[cfg(not(a))] pub use super::r15::{A, B}; }
    pub mod r15 { #[cfg(a)] pub use super::r00::{A as B, B as A}; #[cfg(not(a))] pub use super::r00::{A, B}; }

    pub async fn go(r: rsactor::ActorRef<r00::A>) {
        r.tell(crate::Job).await.ok();
    }
}
