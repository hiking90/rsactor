// A bin of the package, with a `Ping` and a `proto` like those of the lib. Not
// compiled.
use rsactor::{message_handlers, Actor, ActorRef};

mod msgs {
    pub struct Ping;
}

mod proto {
    include!(concat!(env!("OUT_DIR"), "/proto.rs"));
}

struct Ping;

struct Types {
    ping: Ping,
    lib_ping: comparison::Ping,
    msgs_ping: msgs::Ping,
    ticket: proto::Ticket,
}

#[derive(Actor)]
struct Worker;

#[message_handlers]
impl Worker {
    #[handler]
    async fn ping(&mut self, _m: Ping, _: &ActorRef<Self>) {}
}

#[derive(Actor)]
struct Both;

#[message_handlers]
impl Both {
    #[handler]
    async fn ping(&mut self, _m: Ping, _: &ActorRef<Self>) {}
    #[handler]
    async fn ping_of_the_lib(&mut self, _m: comparison::Ping, _: &ActorRef<Self>) {}
}

#[derive(Actor)]
struct Hub {
    ping: Box<dyn rsactor::TellHandler<Ping>>,
}

fn main() {}
