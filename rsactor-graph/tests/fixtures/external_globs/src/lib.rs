// Fixture: a prelude of globs from crates that are not scanned. Following
// their paths during every lookup would try them in every order. Not compiled.
pub mod prelude {
    pub use anyhow::*;
    pub use bytes::*;
    pub use chrono::*;
    pub use futures::*;
    pub use itertools::*;
    pub use serde::*;
    pub use tracing::*;
    pub use uuid::*;
    // A glob whose path starts at a name another glob supplies.
    pub use crate::reexports::*;
    pub use inner::*;
}

pub mod reexports {
    pub mod inner {
        pub struct Job;
    }
}

pub mod app {
    use crate::prelude::*;

    #[derive(rsactor::Actor)]
    pub struct Worker {
        name: Option<String>,
        jobs: Vec<u8>,
    }

    #[rsactor::message_handlers]
    impl Worker {
        #[handler]
        async fn job(&mut self, _m: Job, _: &rsactor::ActorRef<Self>) {}
    }
}
