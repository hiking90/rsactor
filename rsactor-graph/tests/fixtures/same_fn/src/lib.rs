// Fixture: a lib and a bin of one package declare functions with the same
// path. Not compiled.
use rsactor::{message_handlers, spawn, Actor, ActorRef};

pub struct Job;

#[derive(Actor)]
pub struct Router;

#[message_handlers]
impl Router {
    #[handler]
    async fn job(&mut self, _m: Job, _: &ActorRef<Self>) {}
}

#[derive(Actor)]
pub struct Cache;

#[message_handlers]
impl Cache {
    #[handler]
    async fn job(&mut self, _m: Job, _: &ActorRef<Self>) {}
}

pub fn run() -> ActorRef<Router> {
    let (r, _j) = spawn::<Router>(Router);
    r
}

pub async fn boot() {
    let r = run();
    r.tell(Job).await.ok();
}

fn connect() -> ActorRef<Router> {
    run()
}

pub async fn feed() {
    connect().tell(Job).await.ok();
}
