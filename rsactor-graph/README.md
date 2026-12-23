# rsactor-graph

A static analysis tool that draws the actor topology of an
[rsActor](https://github.com/hiking90/rsactor) application: which actor types
exist, which messages each one handles, which actors hold references to which,
who spawns whom, and who sends what to whom.

It parses source files with `syn`. It does not compile the code and does no
type inference. Every edge records how it was judged: one that the tool knows to
be a guess is marked `(assumed)` or `(inferred)`. One without a mark (`exact` in
the JSON) follows from the names in the source as the tool looks them up. That
is not the lookup of the compiler, and a few forms give a wrong edge without a
mark (see [Wrong edges without a mark](#wrong-edges-without-a-mark)). A call the
tool cannot judge is drawn with a `?` or listed in a report (see
[Limitations](#limitations)).

## Requirements

- Rust 1.85 or newer, the same MSRV as rsActor.
- Graphviz `dot` on `PATH`, for SVG output only. JSON and DOT output need
  nothing else. Graphviz is never bundled; install it yourself
  (`brew install graphviz`, `apt install graphviz`, ...).

## Installation

The tool is not published on crates.io yet. From a checkout of this
repository:

```sh
cargo install --path rsactor-graph
# or, without installing
cargo run -p rsactor-graph -- --help
```

## Usage

```sh
# The lib and bins of the package in the current directory, as DOT on stdout
rsactor-graph

# Another project, as SVG
rsactor-graph --manifest-path ../my-app/Cargo.toml --format svg -o topology.svg

# One example of this repository
rsactor-graph --example dining_philosophers --format svg -o dining.svg

# Only the neighbourhood of one actor
rsactor-graph --manifest-path ../my-app/Cargo.toml --focus Router --format svg -o router.svg

# List what could not be judged
rsactor-graph --manifest-path ../my-app/Cargo.toml --report > /dev/null
```

```text
Options:
  --manifest-path <PATH>  Cargo.toml of the workspace or package
  --package <NAME>        Workspace member to scan (default: the package of
                          --manifest-path or of the current directory)
  --example <NAME>        Scan one example instead of the lib and bins
  --format <FORMAT>       json, dot or svg [default: dot]
  -o, --output <FILE>     Write to FILE instead of stdout
  --report                Print the judgement report to stderr
  --focus <ACTOR>         Keep only nodes near ACTOR (full path or unique suffix)
  --depth <N>             Edges to follow from --focus [default: 1]

DOT/SVG only (JSON always carries the full model):
  --holds <MODE>          all, uncovered or none [default: uncovered]
                          uncovered: hide a holds edge if a send or spawn arrow
                          goes the same way between the two nodes
  --no-group-fns          Draw every function sender separately instead of
                          one node per owning type, trait or module
```

When a lib and a bin declare actors with the same path, `--focus` also takes
the actor's node id, which the error message lists
(`actor:bin:app:app::Router`). An actor that is not scanned can be named as
well. From a type-erased handler, `--depth` counts one step to each of its
candidates, although no arrow is drawn there. An edge is kept only if one of
its ends is fewer than `--depth` steps away, so two nodes that are kept may have
an edge that is not drawn. The report always covers the whole scan.

With `--format svg`, if `dot` is not on `PATH`, the DOT text is written next
to the requested file (`-o out.svg` gives `out.dot`; without `-o` it goes to
stdout) and the tool exits with status 1.

### What is scanned

- Without `--example`, the lib and bin targets of the package are merged into
  one graph. With `--example NAME`, only that example is scanned.
- Declarations (actor types, handled messages, struct fields, function
  signatures) are also read from the package's lib and from the libs of the
  workspace members it depends on, directly or through other members.
  Dev-dependencies count only with `--example`, build-dependencies never.
  Crates outside the workspace are not read; an actor from such a crate
  appears as a node with its path only.
- The rsactor crate itself is never scanned; its API is built into the tool.
  Run in this repository without `--example`, the tool finds no actors and
  lists the examples that contain some.
- `#[cfg(test)]` code, functions marked `#[test]`, `#[tokio::test]` or the
  like, and `tests/` targets are skipped.
- Other `cfg` attributes are not evaluated, so every alternative counts: two
  declarations of one actor are drawn as one node with the messages and holds
  of both. A `cfg` on a handler, or on the `impl` around it, is shown in its
  label. When a name, a variable or a field stands for a different type in each
  alternative (`#[cfg(..)] use mock::Store;` and
  `#[cfg(not(..))] use real::Store;`), a send or spawn through it is `?` or
  reported. Code inside a module that is itself an alternative sees that
  alternative only.

## Reading the graph

| Node | Meaning |
|---|---|
| Record with a path and a message list | An actor type and the messages it handles (`Msg -> Reply`, `[cfg(...)]`). `(open: handles any message type)` marks an actor with a handler whose message is a generic parameter of its `impl`: a blanket `impl<M> Message<M>`, or `Worker<T>` handling a `T`. That handler is not in the list. `(unresolved)` marks a message whose type could not be determined; it is written as in the source |
| Rounded box `fn path` | A function that sends or spawns but is not an actor method: a free function, an associated function without `self`, a method of a non-actor type, a trait default method. The initializer of a `static` or `const` is drawn the same way |
| Rounded box `owner` + `N fns: ...` | Several such functions sharing a type, trait or module, drawn as one node (`--no-group-fns` splits them) |
| Dashed ellipse `external (main)` | `main` of a bin or example. The `main`s of all bins of the package share this node |
| Dashed box with `(declaration not scanned)` | An actor that no scanned file declares: it comes from a crate outside the workspace, or a macro or `include!` generates it |
| Dashed rounded box `TellHandler<M>` / `AskHandler<M, R>` | A type-erased handler and the actors in scope that could be behind it. `(unresolved)` marks one whose message or reply type could not be determined; that type is written as in the source, and actors may be missing from the list. `(inferred)` after an actor means that it may handle the message or not: the tool cannot tell whether the two types are the same, for example if one file imports the message by name and the other through a glob of a crate that is not scanned. `(may also be an actor outside this list)` is added if the graph has an actor whose declaration is not scanned or one marked `(open: ..)`, which is not listed for the handler that makes it open |
| Red circle `?` | The receiver of a send could not be determined (one per sender) |

| Edge | Meaning |
|---|---|
| Solid arrow | Sends. One arrow per pair, one line per message: `tell M`, `ask M -> Reply`; other send methods appear by name (`tell_priority M`). The reply is left out if it depends on a generic parameter or on which `cfg` applies, or if the tool cannot tell which handler takes the message. Different messages with one name are written with their full path |
| Bold arrow | `spawn` (or `spawn (spawn_with_options)`) |
| Gray dotted arrow | The actor holds an `ActorRef`/`ActorWeak`/handler of the target in a field or in `type Args`, also inside a container (`Vec`, `Option`, `Arc`, ...) |
| `?` as the message | The message type could not be determined |
| `(assumed)` | The message is `T::f(..)` with no visible signature, assumed to return `T` |
| `(inferred)` | A type name was resolved through the only declared type with that name, or a glob import of a crate that is not scanned may hide the scanned type it was resolved to. A field or return value of such a type is marked as well. So is the actor of a `spawn(Router { .. })` without a type argument if a generic actor in a scanned file has `type Args = S`, which may take the `Router` |
| Dashed arrow | Every line on the arrow is marked `(assumed)` or `(inferred)` |

## Report

`--report` prints one line per entry to stderr:
`[category] file:line (sender): detail`. A `declaration` entry has no
`(sender)`.

| Category | Meaning |
|---|---|
| `declaration` | A declaration could not be read: unparsable file, missing module file, handler without exactly 3 parameters, `impl` target that does not resolve or only to a guess, `ActorRef<T>` or `TellHandler<T>` held with a generic `T`, a field of an actor whose type does not resolve and so may be an alias of an `ActorRef`, `include!`, a module, actor or handler written in the arguments of a macro (`cfg_if!`), or an `Actor` derive, `impl Actor`, `impl Message<M>` or `#[message_handlers]` whose name may come from a glob import of a crate that is not scanned (`use kameo::prelude::*`) |
| `unresolved-edge` | Drawn, but its receiver or message is `?` |
| `unclassified` | Neither the receiver nor a message some actor handles could be determined; not drawn |
| `unsupported-receiver` | The receiver's type is one the rules do not follow: a type that contains an `ActorRef` or handler (a newtype, an enum, `LazyLock`, a slice) or may contain one, because part of it is not known (a generic parameter, a trait object, a type from a crate that is not scanned, a type resolved only to a guess), a generic parameter, a type no scanned file declares, an `ActorRef` of a generic parameter or of a type that differs between `cfg` alternatives |
| `ufcs` | A call written as `ActorRef::tell(&r, m)`, also through an alias or as `<ActorRef<A>>::tell(&r, m)`; not judged |
| `macro-candidate` | A send-like call or an rsactor spawn inside a macro the tool does not read as code: `tokio::select!`, `lazy_static!`, any macro of your own, the body of a `macro_rules!`. Read as code are common macros that take expressions (`println!`, `assert!`, `join!`, `vec!`, `pin!`, ...), if their arguments parse as such |
| `unresolved-spawn` | An rsactor spawn whose actor type could not be determined, or a call of a `spawn` that may or may not be rsactor's |
| `cross-check` | The judged receiver does not handle the judged message. The source compiled, so this means the tool misjudged something. `cannot tell whether ..` means that no handler of the receiver is known to fit, but the message type of one is not known (`fn(u32)`, `S::Input`, an import that differs between `cfg` alternatives) |

## JSON

`--format json` writes the whole model: a `schema_version`, every node, every
edge with its source locations, the report, and the location of each actor and
of the handler of each message it takes. Each edge has a separate
`receiver_resolution` and `message_resolution` (`exact`, `assumed`, `inferred`
or `unresolved`). A handler node has one `resolution`, the weaker of its message
and its reply, and names those of its `candidates` that are marked `(inferred)`
in `inferred_candidates`. If a lib and a bin have types with the same path, the
`id` of the handler node says which target the type is from. Messages are given
by their full path with generic arguments; a name in one that is `unresolved`
may be as the source has it. An edge has the arguments the sent expression
shows: `r.tell(Saved(m))` may give `app::Saved` where the handler takes
`app::Saved<app::Model>`. The DOT/SVG options `--holds` and `--no-group-fns` do
not change the JSON; `--focus` does, because it narrows the scope you asked for.

## Limitations

The tool reads types that are written down or that follow from declarations.
It does not judge:

- values whose type comes from inference across APIs it does not read: a
  generic or `impl Trait` parameter, a value taken out of a channel or other
  external-crate generic, an untyped parameter of a closure that is not passed
  to a known iterator adapter (`for_each`, `map`, `filter`, `filter_map`,
  `find`, `any`, `all`);
- fields of newtypes from other crates, such as axum's
  `State(state): State<AppState>`;
- a `static` or `const` used as a value (`ROUTER.get().unwrap().tell(m)`). A
  function that returns it with a written type is followed;
- the default of a generic argument that is left out (`Handle` for
  `type Handle<A = Router> = ActorRef<A>`);
- `*x` where `x` has a `Deref` impl of the application;
- sends written as UFCS calls, sends and spawns inside macros with their own
  syntax (`select!`), and those in the body of a `macro_rules!`. The latter are
  reported once, where the macro is defined, and not where it is used.

Such calls end up as `?` or in the report.

Whether an actor handles a message is decided by comparing the two types. If the
tool does not read the declaration of a type, because it is in a crate that is
not scanned or a macro or `include!` generates it, two things are assumed:

- It is not an alias of a type with another name. If the handler takes a
  `sqlx::PgPool` and the sender has a `sqlx::Pool<sqlx::Postgres>`, the send
  gets a false `cross-check` entry, and the actor is missing from the node of a
  `TellHandler<sqlx::Pool<sqlx::Postgres>>`.
- One path into a crate that is not scanned is one type. If two packages of the
  workspace give one name to two crates (`msgs = { package = ".." }`), or use
  two versions of a crate, the node of a handler for `msgs::Shutdown` lists the
  actors of both packages, without a mark.

These are left out of the graph, and the report does not list them:

- actors, messages and other types declared inside a function body. Only a
  spawn of such an actor, a send to it, or a send of such a message (`tell ?`)
  is reported;
- handlers of an actor in an `impl` block that is inside a function body or a
  `const _: () = { .. };`, or that a macro of your own generates. A send of such
  a message is drawn, with a false `cross-check` entry. If a macro generates the
  `impl Actor` as well, the entry is missing for a send that is scanned before
  anything else made the type a node;
- what a `cfg_attr` adds. A type with `#[cfg_attr(.., derive(Actor))]` is treated
  like one whose `impl Actor` a macro generates (see below), and the handlers
  under a `#[cfg_attr(.., message_handlers)]` are missing like those a macro
  generates. For `#[cfg_attr(unix, path = "unix.rs")] mod platform;` the tool
  reads `platform.rs` and not `unix.rs`. If there is no `platform.rs`, that is a
  `declaration` entry in the report;
- sends and spawns generated by a macro that another package defines;
- references an actor holds through another struct or enum (`links: Links`,
  where `Links` has an `ActorRef` field), or in a field whose type is a generic
  parameter, alone or in a container (`out: H`, `outs: Vec<H>`). A holds edge
  comes from the types written in the actor's own fields and in `type Args`.

An `impl Actor` that a macro of your own generates (`actor!(Hub);`) is not
seen. If `Hub` also has a `#[message_handlers]` or `impl Message` block outside
the macro, that makes it an actor, and only what its `type Args` holds is
missing. Otherwise it becomes a node only because of an edge to it: an
`ActorRef<Hub>` in a field or `type Args` of another actor, a send through one,
or `spawn::<Hub>(..)`. All its holds edges are then missing, and the report does
not say so. A send from one of its methods starts at the actor if the function
that sends to or spawns `Hub` is scanned before that method's `impl` block, and
at a function node (`fn app::Hub::go`) if it is scanned after it. The items of a
module are scanned in source order, then its child modules. If another actor has
an `ActorRef<Hub>` field, the send starts at the actor in either order.

### Wrong edges without a mark

These forms are drawn with a wrong type and neither `(assumed)` nor
`(inferred)`:

- `(*x).clone()` if `x` is a reference to an `Arc`, `Box` or `Rc` that
  `let x = &self.job;` or a pattern (`if let Some(x) = &self.last`) binds. The
  `T` inside is drawn as the message, not the `Arc<T>`. A `cross-check` entry
  shows it unless the actor handles both, is marked `(open: ..)` or is not
  scanned, or the receiver is a handler marked `(unresolved)`.
- `x.clone()` if `x` is of a crate that is not scanned, is not `Clone` and
  dereferences to a `T` that is, like an `arc_swap::Guard<T>`. The guard is
  drawn as the message, not the `T`, with a `cross-check` entry as above. The
  guards of the locks of std, tokio and parking_lot are known.
- A path that starts with the name of a crate, if the scope declares the same
  name under a `cfg` only. The tool takes the declaration, and does not consider
  that the name is the crate when the `cfg` does not apply:

  ```rust
  #[cfg(feature = "mock")]
  use store_mock as store; // the same with `mod store { .. }`

  // Drawn as `store_mock::Store` only. Without `mock` it is the crate `store`.
  rsactor::spawn::<store::Store>(store);
  ```

- A path that starts with the name of a crate or of a module further out, if the
  scope imports a macro of that name. The import hides neither for the compiler,
  but the tool does not know that it is a macro, and draws an actor
  `(declaration not scanned)` that does not exist:

  ```rust
  use tracing::event;
  // `Store` of the crate `event`, drawn as `tracing::event::Store`.
  struct Front { store: ActorRef<event::Store> }

  mod counter { /* declares the actor `Counter` */ }
  fn run() {
      use metrics::counter;
      // `Counter` of the module, drawn as `metrics::counter::Counter`.
      rsactor::spawn::<counter::Counter>(counter);
  }

  use topic::topic; // a macro of `topic`, a crate that is scanned
  // `Hub` of the crate `topic`, drawn as `topic::topic::Hub`.
  rsactor::spawn::<topic::Hub>(hub);
  ```

- An import that repeats the name of its module, from a crate that is not
  scanned (`use a::b::b;`). It is always taken for a macro. If it is a module,
  `b::X` is drawn as `X` of the crate `b`, or as `X` of the `mod b` that is its
  `cfg` alternative.
- The reply of an `ask`, in two cases; actor and message are right. A generic
  actor has a handler in an `impl Message<Flush> for Worker<Fast>`: its reply is
  also drawn for a `Flush` sent to a `Worker<Slow>`. Or an actor has a handler
  whose message has the name of the sent one but cannot be told to be the same
  type, and another handler, the right one, whose message is unknown: the reply
  of the former is drawn.

## Development

```sh
cargo test -p rsactor-graph
# after an intended output change, regenerate the example snapshots and review the diff
RSACTOR_GRAPH_BLESS=1 cargo test -p rsactor-graph --test examples
```

The trees under `tests/fixtures/` are scanner input only; they are not
compiled.
