// Another bin of the package. Not compiled.
mod msgs {
    pub struct Ping;
}

mod proto {
    include!(concat!(env!("OUT_DIR"), "/proto.rs"));
}

struct Types {
    msgs_ping: msgs::Ping,
    ticket: proto::Ticket,
}

fn main() {}
