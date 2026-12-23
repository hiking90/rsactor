// Fixture: how calls, paths and closures in function bodies are typed. Every
// case sits in its own module. Not compiled.
use rsactor::{message_handlers, Actor, ActorRef};

#[derive(Clone)]
pub struct Job;

impl Job {
    pub fn new() -> Self {
        Job
    }
    pub async fn send_to(self, r: &ActorRef<Router>) {
        r.tell(self).await.ok();
    }
}

#[derive(Actor)]
pub struct Router;

#[message_handlers]
impl Router {
    #[handler]
    async fn job(&mut self, _m: Job, _: &ActorRef<Self>) {}
    #[handler]
    async fn command(&mut self, _m: self_paths::Command, _: &ActorRef<Self>) {}
}

/// Handles `Job` too, so a wrong receiver shows as a wrong edge and not as a
/// cross-check entry.
#[derive(Actor)]
pub struct Cache;

#[message_handlers]
impl Cache {
    #[handler]
    async fn job(&mut self, _m: Job, _: &ActorRef<Self>) {}
}

pub mod self_paths {
    use crate::{Job, Router};
    use rsactor::{spawn, ActorRef};

    /// Same name as the variant below.
    pub struct Stop;
    pub enum Command {
        Start,
        Stop,
    }

    impl Command {
        pub async fn halt(r: &ActorRef<Router>) {
            r.tell(Self::Stop).await.ok();
        }
        pub async fn begin(r: &ActorRef<Router>) {
            r.tell(Self::Start).await.ok();
        }
    }

    pub enum Outlet {
        Local(ActorRef<Router>),
    }

    impl Outlet {
        pub async fn send(&self) {
            match self {
                Self::Local(r) => {
                    r.tell(Job).await.ok();
                }
            }
        }
    }

    pub struct Client {
        r: ActorRef<Router>,
    }

    impl Client {
        pub async fn destructure(self) {
            let Self { r } = self;
            r.tell(Job).await.ok();
        }
    }

    impl Router {
        pub fn start() {
            let _ = spawn(Self {});
        }
    }
}

pub mod clones {
    use crate::{Job, Router};
    use rsactor::ActorRef;
    use std::sync::Arc;

    pub async fn by_ref(rs: &[ActorRef<Router>], m: &Job) {
        for r in rs {
            r.tell(m.clone()).await.ok();
        }
    }

    pub async fn ufcs(r: ActorRef<Router>, shared: Arc<ActorRef<Router>>) {
        let c = ActorRef::clone(&r);
        c.tell(Job).await.ok();
        let s = Arc::clone(&shared);
        s.tell(Job).await.ok();
    }

    fn connect() -> rsactor::Result<ActorRef<Router>> {
        todo!()
    }

    pub async fn rsactor_result() {
        connect().unwrap().tell(Job).await.ok();
    }

    pub async fn range(rs: Vec<ActorRef<Router>>) {
        for r in &rs[1..] {
            r.tell(Job).await.ok();
        }
    }
}

pub mod adapters {
    use crate::{Job, Router};
    use rsactor::ActorRef;

    pub fn chained(rs: Vec<ActorRef<Router>>) {
        rs.iter().filter(|r| r.is_alive()).for_each(|r| {
            let _ = r.blocking_tell(Job, None);
        });
    }
}

pub mod renamed_spawn {
    use crate::Router;
    use rsactor::spawn as start;
    use rsactor::spawn_with_options as start_with;

    pub fn boot() {
        let _ = start::<Router>(Router);
        let _ = start_with::<Router>(Router, Default::default());
    }
}

pub mod token_scan {
    use crate::{Job, Router};
    use rsactor::spawn as start;
    use rsactor::{spawn, ActorRef};

    pub async fn supervise(mut rx: tokio::sync::mpsc::Receiver<()>) {
        tokio::select! {
            Some(()) = rx.recv() => {
                let _ = spawn::<Router>(Router);
                let _ = rsactor::spawn(Router);
                let _ = start::<Router>(Router);
            }
        }
    }

    pub async fn forward(mut rx: tokio::sync::mpsc::Receiver<()>, r: ActorRef<Router>) {
        tokio::select! {
            Some(()) = rx.recv() => {
                r.tell::<Job>(Job).await.ok();
                ActorRef::tell(&r, Job).await.ok();
                rsactor::ActorRef::<Router>::tell(&r, Job).await.ok();
            }
        }
    }

    // None of these is an rsactor spawn or send.
    pub async fn unrelated(mut rx: tokio::sync::mpsc::Receiver<()>, set: JoinSet) {
        tokio::select! {
            Some(()) = rx.recv() => {
                tokio::spawn(async {});
                set.spawn(async {});
                Vec::<u8>::spawn(1);
                Vec::<fn(u8) -> u8>::spawn(1);
                <Router as Service<u8>>::spawn(1);
            }
        }
    }

    pub async fn pinned(r: ActorRef<Router>) {
        let f = std::pin::pin!(r.tell(Job));
        f.await.ok();
    }
}

// The receiver is unknown and the message is an assumption.
pub mod half_known {
    use rsactor::{message_handlers, Actor, ActorRef};

    #[derive(Default)]
    pub struct Work;

    #[derive(Actor)]
    pub struct Worker;

    #[message_handlers]
    impl Worker {
        #[handler]
        async fn work(&mut self, _m: Work, _: &ActorRef<Self>) {}
    }

    pub async fn relay(get: impl Fn() -> ActorRef<Worker>) {
        get().tell(Work::default()).await.ok();
    }
}

pub mod initializers {
    use crate::Router;
    use rsactor::{spawn, ActorRef};
    use std::sync::LazyLock;

    pub static ROUTER: LazyLock<ActorRef<Router>> = LazyLock::new(|| {
        let (r, _h) = spawn::<Router>(Router);
        r
    });

    pub const START: fn() = || {
        let _ = spawn::<Router>(Router);
    };

    pub struct Holder;
    impl Holder {
        const START: fn() = || {
            let _ = spawn::<Router>(Router);
        };
    }

    pub trait Boot {
        const START: fn() = || {
            let _ = spawn::<Router>(Router);
        };
    }

    lazy_static! {
        static ref OTHER: ActorRef<Router> = spawn::<Router>(Router).0;
    }

    // A template: nothing in it runs here.
    macro_rules! start {
        () => {
            spawn::<Router>(Router)
        };
    }
}

pub mod wrappers {
    use crate::{Job, Router};
    use rsactor::{ActorRef, TellHandler};

    pub enum Outlet {
        Local(ActorRef<Router>),
        Erased(Box<dyn TellHandler<Job>>),
    }
    impl Outlet {
        pub async fn tell(&self, _m: Job) {}
    }

    pub struct Shared<T> {
        inner: T,
    }
    impl Shared<ActorRef<Router>> {
        pub async fn tell(&self, _m: Job) {}
    }

    pub async fn feed(o: &Outlet, s: &Shared<ActorRef<Router>>) {
        o.tell(Job).await;
        s.tell(Job).await;
    }

    pub struct Lazy {
        router: std::sync::LazyLock<ActorRef<Router>>,
    }
    impl Lazy {
        pub async fn kick(&self) {
            self.router.tell(Job).await.ok();
        }
    }
}

// Types with a `tell` of their own that are known only in part.
pub mod decorators {
    use crate::{Job, Router};
    use rsactor::{ActorRef, TellHandler};
    use tower::Buffer;

    pub struct Retry<H> {
        inner: H,
        left: u32,
    }
    impl<H: TellHandler<Job>> Retry<H> {
        pub fn new(inner: H, left: u32) -> Self {
            Retry { inner, left }
        }
        pub async fn tell(&self, _m: Job) {}
        pub async fn twice(&self) {
            self.tell(Job).await;
        }
    }

    // The constructor does not show what `H` is.
    pub async fn built(r: ActorRef<Router>) {
        let out = Retry::new(r, 3);
        out.tell(Job).await;
    }

    pub struct Metered {
        inner: Buffer<Job>,
    }
    impl Metered {
        pub fn tell(&self, _m: Job) {}
    }

    pub fn measured(m: &Metered) {
        m.tell(Job);
    }

    // Known to the last field, and none of it is an actor.
    pub struct Stack<T> {
        items: Vec<T>,
        name: Option<String>,
    }
    impl<T> Stack<T> {
        pub fn tell(&mut self, _m: T) {}
    }

    pub fn push(s: &mut Stack<Job>) {
        s.tell(Job);
    }
}

pub mod callee_generics {
    use crate::{Job, Router};
    use rsactor::ActorRef;

    async fn retry<T, F: Fn() -> T>(f: F) -> Option<T> {
        Some(f())
    }

    pub async fn feed(r: ActorRef<Router>) {
        if let Some(job) = retry(|| Job).await {
            r.tell(job).await.ok();
        }
    }

    fn wrap<T>(t: T) -> Option<T> {
        Some(t)
    }

    // An `Option` of something that is not known.
    pub async fn wrapped(r: ActorRef<Router>) {
        r.tell(wrap(Job)).await.ok();
    }

    pub struct Sealed<M>(M);
    pub struct Envelope;
    impl Envelope {
        pub fn open<M>(s: Sealed<M>) -> M {
            s.0
        }
    }

    pub async fn opened(r: ActorRef<Router>, s: Sealed<Job>) {
        r.tell(Envelope::open(s)).await.ok();
    }

    // The callee's `T` is not the caller's `T`, which `Self` still carries.
    pub struct Tagged<M>(M);
    impl<M> Tagged<M> {
        pub fn tag<T>(self, _tag: T) -> Self {
            self
        }
    }

    pub async fn retagged<T>(r: ActorRef<Router>, t: Tagged<T>) {
        r.tell(t.tag(1)).await.ok();
    }
}

pub mod aliases {
    use crate::self_paths::Command;
    use crate::{Job, Router};
    use rsactor::ActorRef;

    pub type Task = Job;
    pub type Cmd = Command;

    pub async fn feed(r: ActorRef<Router>) {
        r.tell(Task::new()).await.ok();
        r.tell(Task {}).await.ok();
        r.tell(Cmd::Stop).await.ok();
    }
}

pub mod shadows {
    use crate::{Cache, Job, Router};
    use rsactor::ActorRef;

    fn connect() -> ActorRef<Cache> {
        todo!()
    }

    pub async fn closure(r: ActorRef<Router>) {
        let connect = || r.clone();
        connect().tell(Job).await.ok();
    }

    pub async fn nested_fn() {
        fn connect() -> ActorRef<Router> {
            todo!()
        }
        async fn sibling() {
            connect().tell(Job).await.ok();
        }
        connect().tell(Job).await.ok();
    }

    pub async fn initializer() {
        let r = {
            fn connect() -> ActorRef<Router> {
                todo!()
            }
            connect()
        };
        r.tell(Job).await.ok();
    }

    pub async fn other() {
        connect().tell(Job).await.ok();
    }

    pub fn spawner() {
        use rsactor::spawn;
        let spawn = |_: Router| {};
        spawn(Router);
    }
}

pub mod nested_impl {
    use crate::{Job, Router};

    pub struct H;

    pub fn install() {
        use rsactor::spawn;
        impl H {
            pub fn go(&self) {
                let _ = spawn::<Router>(Router);
            }
        }
    }

    pub struct Client {
        r: rsactor::ActorRef<Router>,
    }
    impl Client {
        #[cfg(test)]
        pub async fn poke(&self) {
            self.r.tell(Job).await.ok();
        }
    }
}
