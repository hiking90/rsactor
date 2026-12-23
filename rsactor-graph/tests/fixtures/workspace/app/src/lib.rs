// `Router` is declared in a crate this package does not depend on directly.
use facade::Router;

#[derive(rsactor::Actor)]
pub struct Front {
    router: rsactor::ActorRef<Router>,
}
