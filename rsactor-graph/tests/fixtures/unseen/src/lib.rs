// Fixture: names whose declaration no scanned file shows, because a macro
// writes it, an external crate has it or a function body holds it. Every case
// sits in its own module. Not compiled.
use rsactor::{message_handlers, Actor, ActorRef};

pub struct Job;

#[derive(Actor)]
pub struct Router;

#[message_handlers]
impl Router {
    #[handler]
    async fn job(&mut self, _m: Job, _: &ActorRef<Self>) {}
}

pub mod proto {
    tonic::include_proto!("shop");
}

pub mod domain {
    pub struct Item;
    pub struct Order {
        pub item: Item,
        pub items: Vec<Item>,
        pub load: rsactor::MetricsSnapshot,
    }
    impl Order {
        pub fn first(&self) -> Item {
            todo!()
        }
    }
    pub struct Note(pub u32);
}

// The explicit import names the type. The glob's `Order` is another one.
pub mod explicit_import {
    use crate::domain::*;
    use crate::proto::Order;
    use rsactor::{message_handlers, Actor, ActorRef};

    #[derive(Actor)]
    pub struct Stock;

    #[message_handlers]
    impl Stock {
        #[handler]
        async fn order(&mut self, _m: Order, _: &ActorRef<Self>) {}
    }

    pub async fn place(s: ActorRef<Stock>, o: Order) {
        s.tell(o).await.ok();
    }
}

// The path names the module, so a glob around the use of it says nothing about
// the type. `Shelf` has no such glob, the others do.
pub mod around_a_glob {
    pub mod shelf {
        use crate::proto::Order;
        use rsactor::{message_handlers, Actor, ActorRef};

        #[derive(Actor)]
        pub struct Shelf;

        #[message_handlers]
        impl Shelf {
            #[handler]
            async fn order(&mut self, _m: Order, _: &ActorRef<Self>) {}
        }
    }

    use futures::prelude::*;
    use rsactor::{Actor, ActorRef, TellHandler};

    #[derive(Actor)]
    pub struct Gateway {
        out: Box<dyn TellHandler<crate::proto::Order>>,
    }

    pub async fn place(s: ActorRef<shelf::Shelf>, o: crate::proto::Order) {
        s.tell(o).await.ok();
    }

    pub async fn in_a_body(s: ActorRef<shelf::Shelf>) {
        use messages::*;
        let o: crate::proto::Order = read();
        s.tell(o).await.ok();
    }
}

// The alias is the type it is named after, not another one.
pub mod alias_of_one_name {
    use rsactor::{message_handlers, Actor, ActorRef};

    pub type Ticket = crate::proto::Ticket;

    #[derive(Actor)]
    pub struct Desk;

    #[message_handlers]
    impl Desk {
        #[handler]
        async fn ticket(&mut self, _m: Ticket, _: &ActorRef<Self>) {}
    }

    pub async fn aliased(d: ActorRef<Desk>, t: Ticket) {
        d.tell(t).await.ok();
    }

    pub async fn direct(d: ActorRef<Desk>, t: crate::proto::Ticket) {
        d.tell(t).await.ok();
    }
}

// Only the reply is found by its last segment.
pub mod inferred_reply {
    use crate::Job;
    use rsactor::{Actor, AskHandler};

    #[derive(Actor)]
    pub struct Clerk {
        orders: Box<dyn AskHandler<Job, crate::proto::Order>>,
    }

    pub async fn go(orders: Box<dyn AskHandler<Job, crate::proto::Order>>) {
        orders.ask(Job).await.ok();
    }
}

// However the import is written, it is the same type.
pub mod one_key {
    pub mod taker {
        use crate::proto::Ping;
        use rsactor::{message_handlers, Actor, ActorRef};

        #[derive(Actor)]
        pub struct Taker;

        #[message_handlers]
        impl Taker {
            #[handler]
            async fn ping(&mut self, _m: Ping, _: &ActorRef<Self>) {}
        }
    }

    use super::proto::Ping;
    use rsactor::{Actor, TellHandler};

    #[derive(Actor)]
    pub struct Source {
        out: Box<dyn TellHandler<Ping>>,
    }
}

pub mod imported_actor {
    use crate::proto::{Watcher, WatcherRef};
    use crate::Job;
    use rsactor::Actor;

    #[derive(Actor)]
    pub struct Hub {
        peer: WatcherRef,
    }

    pub async fn go() {
        let (w, _h) = rsactor::spawn::<Watcher>(Watcher);
        w.tell(Job).await.ok();
    }

    pub async fn behind_an_alias(w: WatcherRef, lazy: &std::sync::LazyLock<WatcherRef>) {
        w.tell(Job).await.ok();
        lazy.tell(Job).await.ok();
    }
}

// `proto::Order` falls back to `domain::Order`, and so does what it holds.
pub mod inferred {
    use crate::domain::{Item, Note};
    use crate::proto;
    use rsactor::{message_handlers, Actor, ActorRef};

    #[derive(Actor)]
    pub struct Stock;

    #[message_handlers]
    impl Stock {
        #[handler]
        async fn item(&mut self, _m: Item, _: &ActorRef<Self>) {}
        #[handler]
        async fn note(&mut self, _m: Note, _: &ActorRef<Self>) {}
        #[handler]
        async fn load(&mut self, _m: rsactor::MetricsSnapshot, _: &ActorRef<Self>) {}
    }

    pub async fn field(s: ActorRef<Stock>, o: proto::Order) {
        s.tell(o.item).await.ok();
    }

    pub async fn field_of_rsactor(s: ActorRef<Stock>, o: proto::Order) {
        s.tell(o.load).await.ok();
    }

    pub async fn method(s: ActorRef<Stock>, o: proto::Order) {
        s.tell(o.first()).await.ok();
    }

    pub async fn pattern(s: ActorRef<Stock>, o: proto::Order) {
        let proto::Order { item, .. } = o;
        s.tell(item).await.ok();
    }

    pub async fn constructor(s: ActorRef<Stock>) {
        let n = proto::Note(1);
        s.tell(n).await.ok();
    }
}

// An impl of a type that is not seen, next to a declared one of the same name.
// `Session` is an actor that sends nothing, and `Gauge` is no actor.
pub mod impls {
    use crate::{Job, Router};
    use rsactor::ActorRef;

    pub mod session {
        #[derive(rsactor::Actor)]
        pub struct Session;
    }

    impl crate::proto::Session {
        pub async fn close(&self, r: &ActorRef<Router>) {
            r.tell(Job).await.ok();
        }
        pub fn link(&self) -> ActorRef<Router> {
            todo!()
        }
    }

    pub mod config {
        pub struct Gauge {
            pub path: String,
        }
    }

    impl std::ops::Deref for crate::proto::Gauge {
        type Target = ActorRef<Router>;
        fn deref(&self) -> &ActorRef<Router> {
            todo!()
        }
    }

    // Neither has what is declared above: this `link` is that of a trait, and
    // this `tell` reaches no actor.
    pub async fn declared(s: &session::Session, g: &config::Gauge) {
        s.link().tell(Job).await.ok();
        g.tell(Job).await.ok();
    }

    pub mod gauges {
        use crate::{Job, Router};
        use rsactor::{message_handlers, ActorRef};

        pub struct Watch(pub ActorRef<Router>);

        declare_gauge!();

        #[message_handlers]
        impl Gauge {
            #[handler]
            async fn watch(&mut self, m: Watch, _: &ActorRef<Self>) {
                m.0.tell(Job).await.ok();
            }
        }
    }
}

// `net::Handle` is an `ActorRef` by its `Deref`. It is taken for `ui::Handle`,
// which holds none.
pub mod guessed_wrapper {
    pub mod net {
        use crate::{Job, Router};
        use rsactor::ActorRef;

        declare_handle!();

        impl std::ops::Deref for Handle {
            type Target = ActorRef<Router>;
            fn deref(&self) -> &ActorRef<Router> {
                &self.inner
            }
        }

        pub async fn flush_all(handles: &[Handle]) {
            for handle in handles {
                handle.tell(Job).await.ok();
            }
        }

        pub async fn in_a_field(outer: &Outer) {
            outer.handle.tell(Job).await.ok();
        }

        pub struct Outer {
            handle: Handle,
        }

        // Not an actor's, whatever `Handle` is.
        pub async fn declared(handle: &super::ui::Handle) {
            handle.tell(Job).await.ok();
        }
    }

    pub mod ui {
        pub struct Handle {
            pub id: u32,
        }
    }
}

// `Event` can only come from the glob.
pub mod unread_handler {
    use messages::*;

    #[derive(rsactor::Actor)]
    pub struct Front {
        out: Box<dyn rsactor::TellHandler<Event>>,
    }
}

// `messages` may have a `Services` of its own, so all that this one holds is a
// guess there. A type with no declaration, such as `String`, is one too.
pub mod inferred_std {
    use rsactor::{message_handlers, Actor, ActorRef, AskHandler, TellHandler};

    pub struct Flush;

    #[derive(Actor)]
    pub struct Cache;

    #[message_handlers]
    impl Cache {
        #[handler]
        async fn flush(&mut self, _m: Flush, _: &ActorRef<Self>) {}
        #[handler]
        async fn name(&mut self, _m: String, _: &ActorRef<Self>) -> bool {
            true
        }
        #[handler]
        async fn tick(&mut self, _m: (), _: &ActorRef<Self>) {}
    }

    pub struct Services {
        pub flush: Box<dyn AskHandler<Flush, ()>>,
        pub names: Box<dyn AskHandler<String, bool>>,
        pub ticks: Box<dyn TellHandler<()>>,
        pub audit: ActorRef<audit::Audit>,
        pub cache: ActorRef<Cache>,
        pub label: &'static str,
        pub title: String,
    }

    impl Services {
        pub fn global() -> &'static Services {
            todo!()
        }
    }

    pub async fn handlers(title: String) {
        use messages::*;
        let services = Services::global();
        services.flush.ask(crate::inferred_std::Flush).await.ok();
        services.names.ask(title).await.ok();
        services.ticks.tell(()).await.ok();
    }

    pub async fn messages(c: ActorRef<Cache>) {
        use messages::*;
        let services = Services::global();
        c.tell(services.title.clone()).await.ok();
        c.tell(services.label.to_owned()).await.ok();
    }

    pub async fn external_actor() {
        use messages::*;
        Services::global().audit.tell(crate::Job).await.ok();
    }

    pub async fn no_glob(title: String) {
        Services::global().names.ask(title).await.ok();
    }
}

// What a function body declares hides the module's item of the same name.
pub mod body_items {
    use crate::Job;
    use rsactor::{spawn, Actor};

    #[derive(Actor)]
    pub struct Worker;

    #[rsactor::message_handlers]
    impl Worker {
        #[handler]
        async fn job(&mut self, _m: Job, _: &rsactor::ActorRef<Self>) {}
    }

    pub async fn actor() {
        #[derive(Actor)]
        struct Worker;
        let (w, _h) = spawn::<Worker>(Worker);
        w.tell(Job).await.ok();
    }

    pub async fn message(w: rsactor::ActorRef<Worker>) {
        struct Job;
        w.tell(Job).await.ok();
    }

    pub async fn module(w: rsactor::ActorRef<Worker>) {
        mod domain {
            pub struct Item;
        }
        w.tell(domain::Item).await.ok();
    }
}

// A variant of an enum that no scanned file shows is not the struct of the
// same name.
pub mod variants {
    use crate::proto;
    use rsactor::ActorRef;

    pub struct Stop;

    pub async fn go(r: ActorRef<crate::Router>) {
        r.tell(proto::Command::Stop).await.ok();
    }
}

// `rsactor::Error` is a type. The value of that name is the variant.
pub mod rsactor_glob {
    pub enum Event {
        Message(String),
        Error,
    }

    pub mod sender {
        use rsactor::*;
        use super::Event::*;

        pub async fn go(l: ActorRef<super::Listener>) {
            l.tell(Error).await.ok();
        }
    }

    #[derive(rsactor::Actor)]
    pub struct Listener;

    #[rsactor::message_handlers]
    impl Listener {
        #[handler]
        async fn event(&mut self, _m: Event, _: &rsactor::ActorRef<Self>) {}
    }
}

// `messages` is not parsed and may have a `Job` that hides the module's.
pub mod hidden_by_a_glob {
    use crate::{Job, Router};
    use rsactor::ActorRef;

    pub async fn external(r: ActorRef<Router>) {
        use messages::*;
        r.tell(Job).await.ok();
    }

    pub async fn std(r: ActorRef<Router>) {
        use std::collections::*;
        r.tell(Job).await.ok();
    }
}

// `use std::str;` imports a module. The type is still the primitive.
pub mod primitives {
    pub mod echo {
        use rsactor::{message_handlers, Actor, ActorRef};
        use std::str;

        #[derive(Actor)]
        pub struct Echo;

        #[message_handlers]
        impl Echo {
            #[handler]
            async fn text(&mut self, _m: &'static str, _: &ActorRef<Self>) {}
        }

        pub fn check(b: &[u8]) -> bool {
            str::from_utf8(b).is_ok()
        }
    }

    use rsactor::{Actor, TellHandler};

    #[derive(Actor)]
    pub struct Source {
        out: Box<dyn TellHandler<&'static str>>,
    }
}

// The container's name comes from an external crate's glob.
pub mod containers {
    use rsactor::{Actor, ActorRef, TellHandler};
    use tokio::sync::*;

    #[derive(Actor)]
    pub struct Hub {
        peer: OnceCell<ActorRef<super::Router>>,
        out: Mutex<Vec<Box<dyn TellHandler<super::Job>>>>,
        name: OnceCell<String>,
    }
}

// Declarations inside the arguments of a macro.
cfg_if::cfg_if! {
    if #[cfg(unix)] {
        mod unix;

        #[derive(Actor)]
        pub struct Gateway {
            r: ActorRef<Router>,
        }

        #[message_handlers]
        impl Gateway {
            #[handler]
            async fn job(&mut self, _m: Job, _: &ActorRef<Self>) {}
        }
    } else {
        pub const POLL_MS: u64 = 10;
    }
}

include!("actors.rs");

// Nothing to declare here.
thread_local! {
    static DEPTH: u32 = 0;
}

// The attribute is a macro. The module of the same name is not.
mod message_handlers {
    use super::*;

    pub struct Late;

    #[message_handlers]
    impl Router {
        #[handler]
        async fn late(&mut self, _m: Late, _: &ActorRef<Self>) {}
    }
}
