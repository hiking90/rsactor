// Names no actor, only what it needs one for.
use rsactor::TellHandler;

pub struct Job;

pub struct Notifier {
    out: Box<dyn TellHandler<Job>>,
}

impl Notifier {
    pub async fn go(&self) {
        self.out.tell(Job).await.ok();
    }
}
