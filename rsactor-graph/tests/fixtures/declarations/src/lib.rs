// Fixture: which declarations make an actor, a handler or a hold. Every case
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

// An application with a `Message` of its own.
pub mod renamed {
    use crate::{Job, Router};
    use rsactor::{Actor as RsActor, ActorRef, Message as Msg};

    pub enum Message {
        Text(String),
    }

    #[derive(RsActor)]
    pub struct Hub {
        r: ActorRef<Router>,
    }

    impl Msg<Message> for Hub {
        type Reply = ();
        async fn handle(&mut self, _m: Message, _: &ActorRef<Self>) {
            self.r.tell(Job).await.ok();
        }
    }
}

// Another crate's trait of the same name.
pub mod other_framework {
    use actix::prelude::*;

    pub struct Ping;

    impl Message for Ping {
        type Result = ();
    }
}

// Everything here is written like rsactor's, but the names may be kameo's.
pub mod other_prelude {
    use crate::Job;
    use kameo::prelude::*;

    pub struct Worker;

    impl Actor for Worker {
        type Args = ();
    }

    impl Message<Job> for Worker {
        type Reply = ();
    }

    #[derive(Actor)]
    pub struct Derived;

    #[message_handlers]
    impl Derived {
        #[handler]
        async fn job(&mut self, _m: Job, _: &ActorRef<Self>) {}
    }
}

// The same by name, through a module that has the glob.
pub mod local_prelude {
    pub mod prelude {
        pub use kameo::prelude::*;
    }
    use prelude::Actor;

    pub struct Worker;

    impl Actor for Worker {
        type Args = ();
    }
}

pub mod tests_only {
    use crate::{Job, Router};
    use rsactor::{spawn, Actor, ActorRef};

    #[derive(Actor)]
    pub struct Api {
        #[cfg(test)]
        probe: Option<ActorRef<Router>>,
        n: u32,
    }

    #[tokio::test]
    async fn routes() {
        let (r, _j) = spawn::<Router>(Router);
        r.tell(Job).await.ok();
    }
}

// The path of this `Router` ends with the path of the other one.
pub mod declarations {
    #[derive(rsactor::Actor)]
    pub struct Router;
}

// Two messages with one name.
pub mod same_name {
    use rsactor::{message_handlers, Actor, ActorRef, TellHandler};

    pub mod user {
        pub struct Created;
    }
    pub mod order {
        pub struct Created;
    }

    #[derive(Actor)]
    pub struct Audit;

    #[message_handlers]
    impl Audit {
        #[handler]
        async fn user(&mut self, _m: user::Created, _: &ActorRef<Self>) {}
        #[handler]
        async fn order(&mut self, _m: order::Created, _: &ActorRef<Self>) {}
    }

    pub async fn both(a: ActorRef<Audit>) {
        a.tell(user::Created).await.ok();
        a.tell(order::Created).await.ok();
    }

    #[derive(Actor)]
    pub struct Source {
        user: Box<dyn TellHandler<user::Created>>,
        order: Box<dyn TellHandler<order::Created>>,
    }

    // Only one of them on the arrow.
    pub mod single {
        pub async fn one(a: rsactor::ActorRef<super::Audit>) {
            a.tell(super::user::Created).await.ok();
        }
    }
}

// Two messages that differ in an argument only, and the arguments have one name.
pub mod same_argument {
    use rsactor::{message_handlers, Actor, ActorRef};

    pub mod user {
        pub struct Model;
    }
    pub mod order {
        pub struct Model;
    }
    pub struct Saved<T>(pub T);

    #[derive(Actor)]
    pub struct Search;

    #[message_handlers]
    impl Search {
        #[handler]
        async fn user(&mut self, _m: Saved<user::Model>, _: &ActorRef<Self>) {}
        #[handler]
        async fn order(&mut self, _m: Saved<order::Model>, _: &ActorRef<Self>) {}
    }

    pub async fn publish(s: ActorRef<Search>, u: Saved<user::Model>, o: Saved<order::Model>) {
        s.tell(u).await.ok();
        s.tell(o).await.ok();
    }
}

// Two messages with one name, each from a glob that is not read.
pub mod same_unresolved {
    #[derive(rsactor::Actor)]
    pub struct Sink;

    pub mod billing {
        use billing_events::*;
        impl rsactor::Message<Event> for super::Sink {
            type Reply = ();
        }
    }
    pub mod shipping {
        use shipping_events::*;
        impl rsactor::Message<Event> for super::Sink {
            type Reply = ();
        }
    }
}
