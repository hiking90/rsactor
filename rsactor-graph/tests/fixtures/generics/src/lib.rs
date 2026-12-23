// Fixture: generic arguments of type-erased handlers, and actors or messages
// that depend on a generic parameter. Not compiled.
use rsactor::{message_handlers, Actor, ActorRef, AskHandler, Message, TellHandler};
use std::marker::PhantomData;

pub struct User;
pub struct Order;
pub struct Job;
pub struct Saved<T>(pub PhantomData<T>);

#[derive(Actor)]
pub struct UserIndex;

#[message_handlers]
impl UserIndex {
    #[handler]
    async fn saved(&mut self, _m: Saved<User>, _: &ActorRef<Self>) {}
    #[handler]
    async fn job(&mut self, _m: Job, _: &ActorRef<Self>) -> Saved<User> {
        todo!()
    }
}

#[derive(Actor)]
pub struct OrderIndex;

#[message_handlers]
impl OrderIndex {
    #[handler]
    async fn saved(&mut self, _m: Saved<Order>, _: &ActorRef<Self>) {}
    #[handler]
    async fn job(&mut self, _m: Job, _: &ActorRef<Self>) -> Saved<Order> {
        todo!()
    }
}

/// Handles `Saved` of anything.
pub struct AnyIndex;

impl Actor for AnyIndex {
    type Args = ();
    type Error = ();
    type IdleEvent = ();
    async fn on_start(_: (), _: &ActorRef<Self>) -> Result<Self, ()> {
        Ok(AnyIndex)
    }
}

impl<T: Send + 'static> Message<Saved<T>> for AnyIndex {
    type Reply = ();
    async fn handle(&mut self, _m: Saved<T>, _: &ActorRef<Self>) {}
}

#[derive(Actor)]
pub struct Store {
    users: Box<dyn TellHandler<Saved<User>>>,
    orders: Box<dyn TellHandler<Saved<Order>>>,
    asker: Box<dyn AskHandler<Job, Saved<User>>>,
}

pub trait Stage: Send + Sync + 'static {
    type Next: Actor + Message<Job>;
    type Out: Send + 'static;
}

// What the parameter stands for is unknown, so nothing in here names an actor
// or a message.
#[derive(Actor)]
pub struct Bus<E: Clone + Send + 'static, S: Stage> {
    subs: Vec<Box<dyn TellHandler<E>>>,
    out: Box<dyn TellHandler<S::Out>>,
    qualified: Box<dyn TellHandler<<S as Stage>::Out>>,
    next: ActorRef<S::Next>,
}

impl<E: Clone + Send + 'static, S: Stage> Bus<E, S> {
    pub async fn publish(&self, e: E) {
        for sub in &self.subs {
            sub.tell(e.clone()).await.ok();
        }
        self.next.tell(Job).await.ok();
    }

    pub async fn forward(&self, r: ActorRef<UserIndex>, item: S::Out) {
        r.tell(item).await.ok();
    }
}
