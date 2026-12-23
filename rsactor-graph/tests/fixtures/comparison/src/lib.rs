// Fixture: when two types are one. tests/comparison.rs compares the fields of
// the structs named `Types` in pairs; the modules at the end are scanned as an
// application. `main.rs` and `other.rs` are two bins of the package. Not
// compiled.
use rsactor::{message_handlers, Actor, ActorRef};

pub mod msgs {
    pub struct User;
    pub struct Order;
    pub struct Event;
    pub struct Duration;
    pub struct Saved<T>(pub T);
    pub struct Frame<const N: usize>(pub [u8; N]);
    pub trait Task<T> {}
}

pub mod other_msgs {
    pub struct User;
}

// `Ticket`, `User` and `Order` are in it.
pub mod proto {
    include!(concat!(env!("OUT_DIR"), "/proto.rs"));
}

pub struct Ping;

pub struct Types {
    ping: Ping,
    ticket: crate::proto::Ticket,
}

pub mod by_name {
    use crate::msgs::{Event, Frame, Order, Saved, Task, User, User as Person};
    use crate::proto::Ticket;
    use rsactor::BoxFuture;
    use shared_msgs::Shutdown;
    use std::{future::Future, pin::Pin, sync::Arc, time::Duration};

    pub struct Types<T> {
        user: User,
        renamed: Person,
        order: Order,
        event: Event,
        ticket: Ticket,
        shutdown: Shutdown,
        duration: Duration,
        users: Vec<User>,
        saved_user: Saved<User>,
        saved_order: Saved<Order>,
        // What `Saved(order)` shows.
        saved: Saved,
        generic: T,
        generic_users: Vec<T>,
        generic_saved: Saved<T>,
        generic_task: Box<dyn Task<T>>,
        task: Box<dyn Task<User>>,
        task_send: Box<dyn Task<User> + Send>,
        send_task: Box<dyn Send + Task<User>>,
        shared_shutdown: Arc<Shutdown>,
        shared_event: Arc<Event>,
        frame_4: Frame<4>,
        frame_8: Frame<8>,
        bytes_4: [u8; 4],
        bytes_8: [u8; 8],
        stream_user: Box<dyn futures::Stream<Item = User>>,
        stream_order: Box<dyn futures::Stream<Item = Order>>,
        job: Box<dyn FnOnce(u32) + Send>,
        rsactor_error: rsactor::Error,
        fmt_error: std::fmt::Error,
        rsactor_result: rsactor::Result<u32>,
        std_result: Result<u32, rsactor::Error>,
        string_result: Result<u32, String>,
        anyhow_result: anyhow::Result<u32>,
        box_future: BoxFuture<'static, u32>,
        pinned: Pin<Box<dyn Future<Output = u32> + Send>>,
        unit: (),
        pair: (User, Order),
        single: (User,),
        text: &'static str,
        string: String,
    }
}

pub mod by_path {
    pub struct Types {
        user: crate::msgs::User,
        other_user: crate::other_msgs::User,
        saved_user: crate::msgs::Saved<crate::msgs::User>,
        saved: crate::msgs::Saved,
        ticket: crate::proto::Ticket,
        proto_user: crate::proto::User,
        shutdown: shared_msgs::Shutdown,
        event: shared_msgs::Event,
        tokio_duration: tokio::time::Duration,
        duration: crate::msgs::Duration,
        unit: (),
        text: &'static str,
        job: Box<dyn FnOnce(u32) + Send>,
        prelude_error: helpers::prelude::Error,
    }
}

pub mod scanned_glob {
    use crate::msgs::*;

    pub struct Types {
        user: User,
    }
}

pub mod aliases {
    use crate::msgs::{Order, User};
    #[cfg(not(unix))]
    use crate::msgs::Order as Imported;
    #[cfg(unix)]
    use crate::msgs::User as Imported;

    type Account = User;
    type List<T> = Vec<T>;
    #[cfg(unix)]
    type Declared = User;
    #[cfg(not(unix))]
    type Declared = Order;

    pub struct Types {
        account: Account,
        users: List<User>,
        no_argument: List,
        declared_per_cfg: Declared,
        imported_per_cfg: Imported,
    }
}

// Taken for the only `Order` that is declared. `User` is declared more than
// once, so no path to it is.
pub mod inferred {
    declare_order!();

    pub struct Types {
        order: Order,
        proto_order: crate::proto::Order,
        orders: Vec<Order>,
    }
}

pub mod outside_glob {
    use shared_msgs::*;
    use std::sync::Arc;

    pub struct Types {
        shutdown: Shutdown,
        user: User,
        order: Order,
        shared_shutdown: Arc<Shutdown>,
    }
}

pub mod another_glob {
    use more_msgs::*;

    pub struct Types {
        shutdown: Shutdown,
    }
}

pub mod proto_glob {
    use crate::proto::*;

    pub struct Types {
        ticket: Ticket,
    }
}

// The rest is scanned: one message, imported in one way by its receiver and in
// another by its senders.
pub mod stock {
    use crate::proto::*;
    use rsactor::{message_handlers, Actor, ActorRef};
    use shared_msgs::*;

    #[derive(Actor)]
    pub struct Stock;

    #[message_handlers]
    impl Stock {
        #[handler]
        async fn place(&mut self, _m: PlaceOrder, _: &ActorRef<Self>) -> u32 {
            0
        }
        #[handler]
        async fn stop(&mut self, _m: Shutdown, _: &ActorRef<Self>) {}
    }
}

pub mod archive {
    use crate::proto::PlaceOrder;
    use rsactor::{message_handlers, Actor, ActorRef};

    #[derive(Actor)]
    pub struct Archive;

    #[message_handlers]
    impl Archive {
        #[handler]
        async fn place(&mut self, _m: PlaceOrder, _: &ActorRef<Self>) -> u32 {
            0
        }
    }
}

pub mod checkout {
    use crate::proto::PlaceOrder;
    use rsactor::{Actor, ActorRef, AskHandler, TellHandler};
    use shared_msgs::Shutdown;

    #[derive(Actor)]
    pub struct Checkout {
        pub orders: Box<dyn AskHandler<PlaceOrder, u32>>,
        pub on_term: Box<dyn TellHandler<Shutdown>>,
        pub stock: ActorRef<crate::stock::Stock>,
    }

    impl Checkout {
        pub async fn direct(&self, order: PlaceOrder, stop: Shutdown) {
            self.stock.ask(order).await.ok();
            self.stock.tell(stop).await.ok();
        }
    }
}

// `User` may be the actor below or not, so what `start` spawns is not known.
pub mod server {
    use rsactor::{Actor, ActorRef};
    use shared_msgs::*;

    pub struct Server;

    impl Actor for Server {
        type Args = User;
        type Error = rsactor::Error;
        async fn on_start(_: User, _: &ActorRef<Self>) -> Result<Self, Self::Error> {
            Ok(Server)
        }
    }
}

pub mod accounts {
    #[derive(rsactor::Actor)]
    pub struct User;

    pub fn start() {
        let _ = rsactor::spawn(User);
    }
}

// `rsactor::Result<u32>` and what it stands for.
pub mod results {
    use rsactor::{message_handlers, Actor, ActorRef, AskHandler};

    pub struct Load;

    #[derive(Actor)]
    pub struct Loader;

    #[message_handlers]
    impl Loader {
        #[handler]
        async fn load(&mut self, _m: Load, _: &ActorRef<Self>) -> rsactor::Result<u32> {
            Ok(0)
        }
    }

    #[derive(Actor)]
    pub struct Page {
        alias: Box<dyn AskHandler<Load, rsactor::Result<u32>>>,
        written_out: Box<dyn AskHandler<Load, Result<u32, rsactor::Error>>>,
    }
}

// The bin has its own `Ping`, `Worker` and `Hub`.
#[derive(Actor)]
pub struct Worker;

#[message_handlers]
impl Worker {
    #[handler]
    async fn ping(&mut self, _m: Ping, _: &ActorRef<Self>) {}
}

#[derive(Actor)]
pub struct Hub {
    ping: Box<dyn rsactor::TellHandler<Ping>>,
}
