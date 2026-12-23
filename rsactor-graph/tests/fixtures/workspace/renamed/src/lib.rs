// The derive expands to `rsactor::..` paths.
extern crate actors as rsactor;

use actors::{Actor, ActorRef};
use engine::{Job, Router};

#[derive(Actor)]
pub struct Front {
    router: ActorRef<Router>,
}

impl Front {
    pub async fn forward(&self) {
        self.router.tell(Job).await.ok();
    }
}
