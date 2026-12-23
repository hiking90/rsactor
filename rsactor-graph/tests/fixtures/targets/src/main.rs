// The lib under its full path, without a `use`.
async fn run() {
    let r = targets::Router::launch();
    r.tell(targets::Job).await.ok();
}

fn main() {}
