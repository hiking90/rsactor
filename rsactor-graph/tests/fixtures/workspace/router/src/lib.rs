use rsactor::{message_handlers, Actor, ActorRef};

pub struct Job;

#[derive(Actor)]
pub struct Router;

#[message_handlers]
impl Router {
    #[handler]
    async fn job(&mut self, _m: Job, _: &ActorRef<Self>) {}
}
