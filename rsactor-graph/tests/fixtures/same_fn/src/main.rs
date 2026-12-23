// Fixture: the bin half; see lib.rs. Not compiled.
async fn run() -> Result<(), Box<dyn std::error::Error>> {
    same_fn::boot().await;
    Ok(())
}

fn connect() -> rsactor::ActorRef<same_fn::Cache> {
    todo!()
}

#[tokio::main]
async fn main() {
    connect().tell(same_fn::Job).await.ok();
    run().await.unwrap();
}
