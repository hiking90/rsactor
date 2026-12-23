// Fixture: a lib, a bin of the same crate name and a bin that is called like
// a module of the lib. Not compiled.
use rsactor::{message_handlers, Actor, ActorRef};

pub struct Job;

#[derive(Actor)]
pub struct Router;

#[message_handlers]
impl Router {
    #[handler]
    async fn job(&mut self, _m: Job, _: &ActorRef<Self>) {}
}

impl Router {
    pub fn launch() -> ActorRef<Router> {
        todo!()
    }
}

pub mod server {
    pub struct Conn;

    #[derive(rsactor::Actor)]
    pub struct Acceptor;

    #[rsactor::message_handlers]
    impl Acceptor {
        #[handler]
        async fn conn(&mut self, _m: Conn, _: &rsactor::ActorRef<Self>) {}
    }
}

// `server` comes from the first glob. The bin `server` is no path root.
pub mod client {
    use super::*;
    use server::*;

    pub async fn go(a: ActorRef<Acceptor>) {
        a.tell(Conn).await.ok();
    }
}

// A leading `::` does not reach a module.
pub mod outside {
    pub fn start() {
        let _ = rsactor::spawn::<::server::Hub>(::server::Hub);
    }
}
