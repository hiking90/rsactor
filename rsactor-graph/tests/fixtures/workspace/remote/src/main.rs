// Declares no actor of its own.
use remote_actors::{Job, Router};

#[tokio::main]
async fn main() {
    let (router, _join) = rsactor::spawn::<Router>(Router::default());
    router.tell(Job).await.ok();
}
