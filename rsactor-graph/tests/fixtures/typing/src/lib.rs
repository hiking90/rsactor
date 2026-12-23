// Fixture: the types of expressions, messages and replies. Every case sits in
// its own module. Not compiled.
use rsactor::{message_handlers, Actor, ActorRef};

#[derive(Clone)]
pub struct Job;

#[derive(Actor)]
pub struct Router;

#[derive(Actor)]
pub struct Cache;

#[message_handlers]
impl Router {
    #[handler]
    async fn job(&mut self, _m: Job, _: &ActorRef<Self>) {}
    #[handler]
    async fn jobs(&mut self, _m: Vec<Job>, _: &ActorRef<Self>) {}
}

// What a call returns is a future's output only after `.await`.
pub mod futures {
    use crate::{Job, Router};
    use rsactor::{ActorRef, BoxFuture};
    use std::{future::Future, pin::Pin};

    fn boxed() -> Pin<Box<dyn Future<Output = ActorRef<Router>> + Send>> {
        todo!()
    }
    fn alias() -> BoxFuture<'static, ActorRef<Router>> {
        todo!()
    }
    fn job() -> Pin<Box<dyn Future<Output = Job> + Send>> {
        todo!()
    }
    async fn open() -> ActorRef<Router> {
        todo!()
    }

    pub async fn pinned() {
        boxed().await.tell(Job).await.ok();
    }
    pub async fn box_future() {
        let r = alias().await;
        r.tell(Job).await.ok();
    }
    pub async fn message(r: ActorRef<Router>) {
        r.tell(job().await).await.ok();
    }
    pub async fn async_fn() {
        open().await.tell(Job).await.ok();
    }
    pub async fn later() {
        let pending = open();
        pending.await.tell(Job).await.ok();
    }
}

// A send or a spawn that only a macro's expansion shows.
pub mod macros {
    use crate::{Job, Router};
    use rsactor::ActorRef;

    macro_rules! send_or_log {
        ($r:expr, $m:expr) => {
            if let Err(e) = $r.tell($m).await {
                eprintln!("{e}");
            }
        };
    }

    macro_rules! quiet {
        ($e:expr) => {
            $e + 1
        };
    }

    macro_rules! start {
        ($t:ty) => {
            return ::rsactor::spawn::<$t>(())
        };
    }

    macro_rules! start_one_of {
        ($kind:expr) => {
            match $kind {
                Kind::Main => ::rsactor::spawn::<Router>(Router).0,
                Kind::Spare => todo!(),
            }
        };
    }

    pub async fn go(r: ActorRef<Router>) {
        send_or_log!(r, Job);
    }

    pub struct Client {
        r: ActorRef<Router>,
    }

    impl Client {
        retry! {
            pub async fn kick(&self) {
                self.r.tell(Job).await.ok();
            }
        }
    }

    pub fn guard(o: Option<u32>, r: ActorRef<Router>) -> bool {
        matches!(o, Some(_) if r.blocking_tell(Job, None).is_ok())
    }
}

// A spawn function that is passed on instead of called.
pub mod spawn_values {
    use crate::Router;
    use rsactor::spawn;

    pub fn typed(v: Vec<Router>) -> usize {
        v.into_iter().map(spawn::<Router>).count()
    }

    pub fn untyped(v: Vec<Router>) -> usize {
        v.into_iter().map(rsactor::spawn).count()
    }

    pub fn called(r: Router) {
        let _ = rsactor::spawn::<Router>(r);
    }
}

// A generic parameter says nothing about the message.
pub mod generic_messages {
    use crate::{Job, Router};
    use rsactor::{Actor, ActorRef, Message};

    pub struct Batch<T> {
        pub items: Vec<T>,
    }

    pub trait Event: Send + 'static {}

    #[derive(Actor)]
    pub struct Bus;

    impl<E: Event> Message<E> for Bus {
        type Reply = ();
        async fn handle(&mut self, _: E, _: &ActorRef<Self>) {}
    }

    pub async fn omitted(r: ActorRef<Router>) {
        let b = Batch { items: vec![Job] };
        r.tell(b.items).await.ok();
    }

    pub async fn given(r: ActorRef<Router>, b: Batch<Job>) {
        r.tell(b.items).await.ok();
    }

    pub async fn impl_trait(b: &ActorRef<Bus>, e: impl Event) {
        b.tell(e).await.ok();
    }

    pub async fn parameter<E: Event>(b: &ActorRef<Bus>, e: E) {
        b.tell(e).await.ok();
    }
}

// The defaults of omitted arguments are not followed.
pub mod omitted_arguments {
    use crate::{Cache, Job, Router};
    use rsactor::{Actor, ActorRef};

    pub type Handle<A = Router> = ActorRef<A>;

    pub struct Pair<A: Actor> {
        main: Handle,
        other: ActorRef<A>,
    }

    pub async fn go(p: Pair<Cache>) {
        p.main.tell(Job).await.ok();
    }
}

// Sends that do not look like `r.tell(m)`.
pub mod other_forms {
    use crate::{Job, Router};
    use rsactor::{spawn, ActorRef, ActorRef as Addr, TellHandler, WeakTellHandler};

    pub type RouterRef = ActorRef<Router>;

    pub async fn renamed(r: ActorRef<Router>) {
        Addr::tell(&r, Job).await.ok();
    }

    pub async fn through_an_alias(r: ActorRef<Router>) {
        RouterRef::tell(&r, Job).await.ok();
    }

    pub async fn qualified(r: ActorRef<Router>) {
        <ActorRef<Router>>::tell(&r, Job).await.ok();
    }

    pub async fn tuple_index() {
        let r = spawn::<Router>(Router).0;
        r.tell(Job).await.ok();
    }

    pub async fn rest_of_a_slice(rs: &[ActorRef<Router>]) {
        if let [_first, rest @ ..] = rs {
            for r in rest {
                r.tell(Job).await.ok();
            }
        }
    }

    // Its message is not known, and the arrow says so. So does the report.
    pub async fn erased(out: Box<dyn TellHandler<Job>>, next: impl Fn() -> Job) {
        out.tell(next()).await.ok();
    }

    pub trait Fan {
        fn tell(&self, m: Job);
    }

    impl Fan for [ActorRef<Router>] {
        fn tell(&self, _m: Job) {}
    }

    pub fn on_a_slice(rs: &[ActorRef<Router>]) {
        rs.tell(Job);
    }

    impl Fan for dyn WeakTellHandler<Job> {
        fn tell(&self, _m: Job) {}
    }

    pub fn on_a_weak_handler(w: &dyn WeakTellHandler<Job>) {
        w.tell(Job);
    }
}

// Receivers and messages that go through an `Option` or a branch.
pub mod choices {
    use crate::{Job, Router};
    use rsactor::ActorRef;
    use std::collections::HashMap;

    pub struct Pool {
        primary: ActorRef<Router>,
        current: Option<ActorRef<Router>>,
        pending: Option<Job>,
        routes: HashMap<u32, ActorRef<Router>>,
    }

    impl Pool {
        fn spare(&self) -> &ActorRef<Router> {
            &self.primary
        }

        pub async fn a_default(&self, id: u32) {
            self.routes.get(&id).unwrap_or(&self.primary).tell(Job).await.ok();
            let target = self.current.clone().unwrap_or_else(|| self.primary.clone());
            target.tell(Job).await.ok();
        }

        pub async fn or_an_error(&self) -> Result<(), &'static str> {
            let target = self.current.clone().ok_or_else(|| "no router")?;
            target.tell(Job).await.ok();
            self.current.as_ref().ok_or("no router")?.tell(Job).await.ok();
            Ok(())
        }

        pub async fn taken(&mut self) {
            if let Some(job) = self.pending.take() {
                self.primary.tell(job).await.ok();
            }
        }

        // One branch shows the `&`, the other does not.
        pub async fn branches(&self, first: bool, fallback: &ActorRef<Router>) {
            let target = if first { &self.primary } else { self.spare() };
            target.tell(Job).await.ok();
            let target = match self.routes.get(&1) {
                Some(r) => r,
                None => fallback,
            };
            target.tell(Job).await.ok();
        }
    }
}

// `None` in a pattern is no new name for what is matched, so the `None`s in the
// arm say nothing about the type. Every send but the first goes to `Cache`.
pub mod nothing {
    use crate::{Cache, Job, Router};
    use rsactor::ActorRef;

    pub struct Links {
        router: Option<ActorRef<Router>>,
        cache: ActorRef<Cache>,
        remotes: Vec<(u32, ActorRef<Cache>)>,
    }

    impl Links {
        pub async fn both(&self) {
            let (router, cache) = match &self.router {
                Some(r) => (Some(r.clone()), Some(self.cache.clone())),
                None => (None, None),
            };
            if let Some(r) = router {
                r.tell(Job).await.ok();
            }
            if let Some(c) = cache {
                c.tell(Job).await.ok();
            }
        }

        pub async fn found(&self) {
            match &self.router {
                Some(_) => {}
                None => {
                    let mut found = None;
                    for (_, r) in &self.remotes {
                        found = Some(r.clone());
                    }
                    if let Some(r) = found {
                        r.tell(Job).await.ok();
                    }
                }
            }
        }
    }
}

// `self` has the type written after it.
pub mod typed_self {
    use rsactor::{message_handlers, Actor, ActorRef};
    use std::{pin::Pin, sync::Arc};

    #[derive(Clone)]
    pub struct Event;

    #[derive(Actor)]
    pub struct Bus;

    #[message_handlers]
    impl Bus {
        #[handler]
        async fn shared(&mut self, _m: Arc<Event>, _: &ActorRef<Self>) {}
        #[handler]
        async fn event(&mut self, _m: Event, _: &ActorRef<Self>) {}
    }

    impl Event {
        pub async fn owned(self: Arc<Self>, bus: &ActorRef<Bus>) {
            bus.tell(self).await.ok();
        }
        pub async fn borrowed(self: &Arc<Self>, bus: &ActorRef<Bus>) {
            bus.tell(self.clone()).await.ok();
        }
        pub async fn inner(self: Arc<Self>, bus: &ActorRef<Bus>) {
            bus.tell((*self).clone()).await.ok();
        }
        // Not a type that is followed, so it is taken for `Self`.
        pub async fn pinned(self: Pin<&mut Self>, bus: &ActorRef<Bus>) {
            bus.tell(self.clone()).await.ok();
        }
    }
}

// What these give is not a clone of the receiver. Every message has the type
// rustc gives it, and `Sink` handles just those.
pub mod other_clones {
    use rsactor::{message_handlers, Actor, ActorRef};
    use std::cell::RefCell;
    use std::ffi::{CStr, CString, OsStr, OsString};
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

    #[derive(Clone)]
    pub struct Snapshot;

    pub trait Event {
        fn clone_boxed(&self) -> Box<dyn Event>;
    }
    pub struct Login;
    impl Event for Login {
        fn clone_boxed(&self) -> Box<dyn Event> {
            todo!()
        }
    }

    #[derive(Actor)]
    pub struct Sink;

    #[message_handlers]
    impl Sink {
        #[handler]
        async fn snapshot(&mut self, _m: Snapshot, _: &ActorRef<Self>) {}
        #[handler]
        async fn shared(&mut self, _m: Arc<Snapshot>, _: &ActorRef<Self>) {}
        #[handler]
        async fn path(&mut self, _m: PathBuf, _: &ActorRef<Self>) {}
        #[handler]
        async fn os(&mut self, _m: OsString, _: &ActorRef<Self>) {}
        #[handler]
        async fn c(&mut self, _m: CString, _: &ActorRef<Self>) {}
        #[handler]
        async fn event(&mut self, _m: Box<dyn Event>, _: &ActorRef<Self>) {}
    }

    pub struct Shared {
        state: Mutex<Snapshot>,
        lazy: LazyLock<Snapshot>,
        lazy_shared: LazyLock<Arc<Snapshot>>,
        lazy_with: LazyLock<Snapshot, fn() -> Snapshot>,
    }

    impl Shared {
        fn state(&self) -> MutexGuard<'_, Snapshot> {
            todo!()
        }
        async fn tokio(&self) -> tokio::sync::MutexGuard<'_, Snapshot> {
            todo!()
        }
        fn cell(&self) -> std::cell::Ref<'_, Snapshot> {
            todo!()
        }
        async fn owned(&self) -> tokio::sync::OwnedMutexGuard<Snapshot> {
            todo!()
        }
        fn mapped(&self) -> tokio::sync::OwnedMappedMutexGuard<Login, Snapshot> {
            todo!()
        }
        fn watched(&self) -> tokio::sync::watch::Ref<'_, Snapshot> {
            todo!()
        }

        pub async fn cloned(&self, s: &ActorRef<Sink>) {
            s.tell(self.state().clone()).await.ok();
            s.tell(self.tokio().await.clone()).await.ok();
            s.tell(self.cell().clone()).await.ok();
            s.tell(self.lazy.clone()).await.ok();
            s.tell(self.lazy_shared.clone()).await.ok();
            s.tell(self.lazy_with.clone()).await.ok();
        }

        pub async fn guards(&self, s: &ActorRef<Sink>) {
            s.tell(self.owned().await.clone()).await.ok();
            s.tell(self.mapped().clone()).await.ok();
            s.tell(self.watched().clone()).await.ok();
        }

        pub async fn dereferenced(&self, s: &ActorRef<Sink>) {
            s.tell((*self.state()).clone()).await.ok();
            let guard = self.tokio().await;
            s.tell((*guard).clone()).await.ok();
            s.tell((*self.lazy_shared).clone()).await.ok();
            s.tell((**self.lazy_shared).clone()).await.ok();
        }
    }

    pub async fn owned(s: &ActorRef<Sink>, path: &Path, os: &OsStr, c: &CStr) {
        s.tell(path.to_owned()).await.ok();
        s.tell(os.to_owned()).await.ok();
        s.tell(c.to_owned()).await.ok();
    }

    // Its signature is that of `Event`.
    pub async fn boxed(s: &ActorRef<Sink>, login: Login) {
        s.tell(login.clone_boxed()).await.ok();
    }
}

pub mod not_a_message {
    use crate::{Job, Router};
    use rsactor::ActorRef;

    pub trait FromEvent {
        fn from_event(n: u32) -> Self;
    }

    // The trait is not the message.
    pub async fn trait_call(r: ActorRef<Router>) {
        r.tell(<Job as FromEvent>::from_event(1)).await.ok();
    }

    pub enum Cmd {
        Start,
        Stop,
    }

    // `Start` in the pattern is the variant and not a new name for it.
    pub async fn unit_variant(r: ActorRef<Router>) {
        use Cmd::*;
        match read() {
            Start => {
                r.tell(Start).await.ok();
            }
            Stop => {}
        }
    }

    pub async fn test_only(r: ActorRef<Router>) {
        #[cfg(test)]
        r.tell(Job).await.ok();
        #[cfg(test)]
        async fn probe(r: ActorRef<Router>) {
            r.tell(Job).await.ok();
        }
    }
}

pub mod cloned {
    use crate::{Job, Router};
    use rsactor::ActorRef;

    pub struct Queue {
        cur: Option<Job>,
        r: ActorRef<Router>,
    }

    impl Queue {
        fn current(&self) -> Option<&Job> {
            self.cur.as_ref()
        }
        pub async fn option(&self) {
            if let Some(job) = self.current().cloned() {
                self.r.tell(job).await.ok();
            }
        }
        pub async fn iterator(&self, jobs: Vec<&Job>) {
            for job in jobs.iter().cloned() {
                self.r.tell(job.clone()).await.ok();
            }
        }
        pub async fn copied(&self) {
            let job = self.current().copied().unwrap();
            self.r.tell(job).await.ok();
        }
    }
}

// Methods of std containers that hold a `T`, `&T`, `Box<T>`, `Arc<T>` or
// `Rc<T>`. Every message has the type rustc gives it, and `Sink` handles just
// those.
pub mod containers {
    use crate::Job;
    use rsactor::{message_handlers, Actor, ActorRef};
    use std::{collections::HashMap, rc::Rc, sync::Arc};

    #[derive(Actor)]
    pub struct Sink;

    #[message_handlers]
    impl Sink {
        #[handler]
        async fn job(&mut self, _m: Job, _: &ActorRef<Self>) {}
        #[handler]
        async fn jobs(&mut self, _m: Vec<Job>, _: &ActorRef<Self>) {}
        #[handler]
        async fn fixed(&mut self, _m: &'static Job, _: &ActorRef<Self>) {}
        #[handler]
        async fn boxed(&mut self, _m: Box<Job>, _: &ActorRef<Self>) {}
        #[handler]
        async fn shared(&mut self, _m: Arc<Job>, _: &ActorRef<Self>) {}
        #[handler]
        async fn name(&mut self, _m: &'static str, _: &ActorRef<Self>) {}
        #[handler]
        async fn text(&mut self, _m: String, _: &ActorRef<Self>) {}
    }

    pub struct Last {
        boxed: Option<Box<Job>>,
        shared: Option<Arc<Job>>,
        counted: Option<Rc<Job>>,
        fixed: Option<&'static Job>,
        all: Option<Vec<Job>>,
        text: Option<String>,
    }

    pub async fn as_deref(s: &ActorRef<Sink>, last: Last) {
        if let Some(job) = last.boxed.as_deref() {
            s.tell(job.clone()).await.ok();
        }
        s.tell(last.shared.as_deref().cloned().unwrap()).await.ok();
        s.tell(last.counted.as_deref().cloned().unwrap()).await.ok();
        s.tell(last.fixed.as_deref().cloned().unwrap()).await.ok();
        for job in last.all.as_deref().unwrap_or_default() {
            s.tell(job.clone()).await.ok();
        }
        s.tell(last.text.as_deref().unwrap().to_owned()).await.ok();
    }

    // The `&` of the item is not the one that the method adds.
    pub async fn references(s: &ActorRef<Sink>, jobs: Vec<&'static Job>, last: Last) {
        s.tell(jobs.get(0).cloned().unwrap()).await.ok();
        s.tell(jobs.first().unwrap().clone()).await.ok();
        s.tell(*jobs.last().unwrap()).await.ok();
        for job in jobs.iter().copied() {
            s.tell(job).await.ok();
        }
        s.tell(last.fixed.as_ref().copied().unwrap()).await.ok();
        for job in jobs.into_iter() {
            s.tell(job).await.ok();
        }
    }

    pub async fn maps(s: &ActorRef<Sink>, m: HashMap<&'static str, &'static str>) {
        s.tell(m.get("a").copied().unwrap()).await.ok();
        for name in m.keys().copied() {
            s.tell(name).await.ok();
        }
        for name in m.values().cloned() {
            s.tell(name).await.ok();
        }
        for (key, value) in m.iter() {
            s.tell(*key).await.ok();
            s.tell(value.to_owned()).await.ok();
        }
        for name in m.into_values() {
            s.tell(name).await.ok();
        }
    }

    pub async fn pointers(s: &ActorRef<Sink>, a: Vec<Arc<Job>>, b: Vec<Box<Job>>) {
        s.tell(a.first().cloned().unwrap()).await.ok();
        s.tell(b.iter().next().unwrap().clone()).await.ok();
    }

    // `*x` takes the `&` of the item away, and only then the `Arc`.
    pub async fn dereferenced(s: &ActorRef<Sink>, a: Vec<Arc<Job>>, b: &[Box<Job>]) {
        s.tell((*a.first().unwrap()).clone()).await.ok();
        for job in a.iter() {
            s.tell((*job).clone()).await.ok();
        }
        for job in &a {
            s.tell((*job).clone()).await.ok();
        }
        for job in a.get(1..).unwrap() {
            s.tell((*job).clone()).await.ok();
        }
        for job in b {
            s.tell((*job).clone()).await.ok();
        }
        for job in &a {
            s.tell((**job).clone()).await.ok();
        }
        for job in a {
            s.tell((*job).clone()).await.ok();
        }
    }

    pub async fn clone_by_path(s: &ActorRef<Sink>, a: Vec<&'static Arc<Job>>) {
        s.tell(Arc::clone(a.first().unwrap())).await.ok();
    }

    pub async fn part(s: &ActorRef<Sink>, jobs: Vec<Vec<Job>>) {
        for batch in jobs.get(1..).unwrap() {
            s.tell(batch.clone()).await.ok();
        }
    }
}

// `*x` of a type with a `Deref` that is not read.
pub mod deref_impls {
    use crate::{Job, Router};
    use rsactor::ActorRef;
    use std::{ops::Deref, sync::LazyLock};

    #[derive(Clone)]
    pub struct Shared(Job);

    impl Deref for Shared {
        type Target = Job;
        fn deref(&self) -> &Job {
            &self.0
        }
    }

    impl Shared {
        pub async fn inside(&self, r: ActorRef<Router>) {
            let shared = (*self).clone();
            r.tell(shared.0).await.ok();
        }
    }

    pub struct Client {
        shared: Shared,
        lazy: LazyLock<Job>,
    }

    pub async fn declared(r: ActorRef<Router>, c: Client) {
        r.tell((*c.shared).clone()).await.ok();
    }

    pub async fn of_std(r: ActorRef<Router>, c: Client) {
        r.tell((*c.lazy).clone()).await.ok();
    }
}

// The reply belongs to the handler of this message, arguments included.
pub mod replies {
    use rsactor::{message_handlers, Actor, ActorRef, AskHandler, Message};
    use std::{marker::PhantomData, sync::Arc};

    pub struct User;
    pub struct Order;
    pub struct Tick;
    pub struct Get<T>(pub u64, pub PhantomData<T>);

    #[derive(Actor)]
    pub struct Store;

    #[message_handlers]
    impl Store {
        #[handler]
        async fn user(&mut self, _m: Get<User>, _: &ActorRef<Self>) -> Option<User> {
            None
        }
        #[handler]
        async fn order(&mut self, _m: Get<Order>, _: &ActorRef<Self>) -> Option<Order> {
            None
        }
    }

    #[derive(Actor)]
    pub struct Bus;

    impl<E: Send + Sync + 'static> Message<Arc<E>> for Bus {
        type Reply = u32;
        async fn handle(&mut self, _m: Arc<E>, _: &ActorRef<Self>) -> u32 {
            0
        }
    }

    pub async fn argument(s: ActorRef<Store>, m: Get<Order>) {
        let _ = s.ask(m).await;
    }

    pub async fn argument_unknown(s: ActorRef<Store>) {
        let _ = s.ask(Get(1, PhantomData)).await;
    }

    pub async fn generic_handler(b: ActorRef<Bus>, e: Arc<Tick>) {
        b.ask(e).await.ok();
    }

    // `*e` is the `Arc`, which `Bus` handles, and not the `Tick`.
    pub async fn dereferenced(b: ActorRef<Bus>, e: &Arc<Tick>) {
        b.ask((*e).clone()).await.ok();
    }

    pub async fn unit(h: Box<dyn AskHandler<Tick, ()>>) {
        h.ask(Tick).await.ok();
    }

    pub async fn not_handled(b: ActorRef<Bus>, t: Tick) {
        b.tell(t).await.ok();
    }
}

pub mod candidates {
    use rsactor::{message_handlers, Actor, ActorRef, AskHandler, TellHandler};

    pub struct Get;
    pub struct User;

    #[derive(Actor)]
    pub struct Store<T: Clone + Send + 'static> {
        v: Option<T>,
    }

    #[message_handlers]
    impl<T: Clone + Send + 'static> Store<T> {
        #[handler]
        async fn get(&mut self, _m: Get, _: &ActorRef<Self>) -> Option<T> {
            self.v.clone()
        }
        #[handler]
        async fn put(&mut self, m: Vec<T>, _: &ActorRef<Self>) {}
    }

    #[derive(Actor)]
    pub struct Front {
        get: Box<dyn AskHandler<Get, Option<User>>>,
        put: Box<dyn TellHandler<Vec<User>>>,
        count: Box<dyn AskHandler<Get, u32>>,
    }

    pub trait Task<T> {}
    pub struct Load;

    #[derive(Actor)]
    pub struct Loader<T: Clone + Send + 'static> {
        v: Option<T>,
    }

    #[message_handlers]
    impl<T: Clone + Send + 'static> Loader<T> {
        #[handler]
        async fn load(&mut self, _m: Load, _: &ActorRef<Self>) -> rsactor::Result<u32> {
            Ok(0)
        }
        #[handler]
        async fn run(&mut self, _m: Box<dyn Task<T>>, _: &ActorRef<Self>) {}
    }

    // The first is what `rsactor::Result<u32>` stands for.
    #[derive(Actor)]
    pub struct Page {
        load: Box<dyn AskHandler<Load, Result<u32, rsactor::Error>>>,
        other: Box<dyn AskHandler<Load, Result<u32, String>>>,
        run: Box<dyn TellHandler<Box<dyn Task<User>>>>,
    }
}
