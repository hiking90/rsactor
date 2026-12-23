// Fixture: globs, visibility and namespaces in name resolution. Every case
// sits in its own module. Not compiled.
use rsactor::{message_handlers, Actor, ActorRef};

pub struct Job;

#[derive(Actor)]
pub struct Router;

#[message_handlers]
impl Router {
    #[handler]
    async fn job(&mut self, _m: Job, _: &ActorRef<Self>) {}
    #[handler]
    async fn ping(&mut self, _m: msgs::Ping, _: &ActorRef<Self>) {}
}

pub mod msgs {
    pub struct Ping;
}

// A glob supplies only the names its target has. `rsactor`, `spawn` and `Job`
// are not variants of `Level`.
pub mod enum_glob {
    use crate::{Job, Router};
    use rsactor::spawn;
    use Level::*;

    pub enum Level {
        Low,
        High,
    }

    pub async fn go() {
        let _ = (Low, High);
        let (r, _h) = spawn::<Router>(Router);
        r.tell(Job).await.ok();
    }
}

pub mod block_glob {
    use crate::{Job, Router};
    use rsactor::{spawn, ActorRef};

    pub async fn variants() {
        use crate::enum_glob::Level::*;
        let _ = (Low, High);
        let (r, _h) = spawn::<Router>(Router);
        r.tell(Job).await.ok();
    }

    pub async fn known_crates(r: ActorRef<Router>) {
        use rsactor::*;
        use std::collections::*;
        r.tell(Job).await.ok();
    }
}

// Private names of `util` and `quiet` stay out of a glob; `rsactor::spawn` and
// `loud::Ping` are the ones in scope.
pub mod private_names {
    mod util {
        use tokio::spawn;
        pub fn bg() {
            spawn(async {});
        }
    }
    mod quiet {
        struct Ping;
        pub fn unrelated() {}
    }
    mod loud {
        pub(crate) use crate::msgs::Ping;
    }
    pub mod boot {
        use super::loud::*;
        use super::quiet::*;
        use super::util::*;
        use rsactor::*;

        pub async fn boot(r: ActorRef<crate::Router>) {
            bg();
            let _ = spawn::<crate::Router>(crate::Router);
            r.tell(Ping).await.ok();
        }

        // Private names do reach a child module.
        pub mod child {
            use super::*;

            pub async fn go(r: ActorRef<crate::Router>) {
                r.tell(Ping).await.ok();
            }
        }
    }
}

// `parent` is reached twice: through `prelude`, which does not see its private
// `Secret`, and through `super::*`, which does.
pub mod two_ways {
    pub mod prelude {
        pub use super::parent::*;
    }
    pub mod parent {
        struct Secret;

        pub mod child {
            use super::super::prelude::*;
            use super::*;

            pub async fn go(r: rsactor::ActorRef<super::Vault>) {
                r.tell(Secret).await.ok();
            }
        }

        #[derive(rsactor::Actor)]
        pub struct Vault;

        #[rsactor::message_handlers]
        impl Vault {
            #[handler]
            async fn secret(&mut self, _m: Secret, _: &rsactor::ActorRef<Self>) {}
        }
    }
    pub mod elsewhere {
        pub struct Secret;
    }
}

// `sync` is the named import, not the module of the same name that a glob
// offers, so nothing is known about the `Ping` of `sync::*`.
pub mod shadowed_root {
    mod sync {
        pub struct Ping;
    }
    pub mod inner {
        use super::*;
        use sync::*;
        use tokio::sync;

        pub async fn go(r: rsactor::ActorRef<crate::Router>) {
            r.tell(Ping).await.ok();
        }
    }
}

// Containers that arrive through a std glob are still looked into.
pub mod std_glob {
    use crate::{Job, Router};
    use rsactor::{Actor, ActorRef};
    use std::collections::*;

    #[derive(Actor)]
    pub struct Hub {
        routers: HashMap<u32, ActorRef<Router>>,
    }

    impl Hub {
        pub async fn fan(&self) {
            for r in self.routers.values() {
                r.tell(Job).await.ok();
            }
        }
    }
}

// Types of a std glob that cannot be an alias of an `ActorRef`.
pub mod std_values {
    use rsactor::Actor;
    use std::sync::atomic::*;
    use std::time::*;

    #[derive(Actor)]
    pub struct Meter {
        hits: AtomicU64,
        every: Duration,
        // In the prelude of edition 2024.
        tasks: Vec<std::pin::Pin<Box<dyn Future<Output = ()> + Send>>>,
    }
}

// `anyhow::anyhow` is a macro, so every `Result` here is `anyhow::Result`.
pub mod macro_of_its_crate {
    pub mod with_the_macro {
        use anyhow::{anyhow, Result};
        use rsactor::{Actor, AskHandler};

        #[derive(Actor)]
        pub struct One {
            get: Box<dyn AskHandler<crate::Job, Result<u32>>>,
        }
    }

    pub mod without {
        use anyhow::Result;
        use rsactor::{Actor, AskHandler};

        #[derive(Actor)]
        pub struct Two {
            get: Box<dyn AskHandler<crate::Job, Result<u32>>>,
        }
    }

    pub async fn in_a_body() {
        use anyhow::{anyhow, Result};
        let get: Box<dyn rsactor::AskHandler<crate::Job, Result<u32>>> = read();
        get.ask(crate::Job).await.ok();
    }
}

// A module and a function with one name live in different namespaces.
pub mod namespaces {
    use crate::Job;
    use connect::connect;

    mod connect {
        pub fn connect() -> rsactor::ActorRef<crate::Router> {
            todo!()
        }
    }

    pub async fn feed() {
        connect().tell(Job).await.ok();
    }

    pub mod sup {
        use rsactor::spawn;

        mod spawn {
            pub struct Opts;
        }

        pub fn boot() {
            let _ = spawn::Opts;
            let _ = spawn::<crate::Router>(crate::Router);
        }
    }
}

// A block-level `use` whose path starts at another block-level `use`.
pub mod block_chain {
    pub async fn go(r: rsactor::ActorRef<crate::Router>) {
        use crate::msgs;
        use msgs::Ping;
        r.tell(Ping).await.ok();
    }
}

// The alias is found by its last segment only, so what it expands to is no
// more certain than that.
pub mod inferred_alias {
    mod handles {
        pub type RouterRef = rsactor::ActorRef<crate::Router>;
    }
    macro_rules! reexport {
        () => {
            pub use super::handles::RouterRef;
        };
    }
    mod prelude {
        reexport!();
    }
    use prelude::RouterRef;

    #[derive(rsactor::Actor)]
    pub struct Front {
        router: RouterRef,
    }
}

// Const parameters are not type arguments.
pub mod const_params {
    use crate::{Job, Router};
    use rsactor::{Actor, ActorRef};

    pub struct Pool<const N: usize, A: Actor> {
        refs: [ActorRef<A>; N],
    }

    pub async fn feed<const N: usize>(p: Pool<N, Router>, q: Pool<4, Router>) {
        p.refs[0].tell(Job).await.ok();
        q.refs[0].tell(Job).await.ok();
    }
}
