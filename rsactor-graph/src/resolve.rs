// Copyright 2022 Jeff Kim <hiking90@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Name resolution in the type and value namespaces.
//!
//! Resolution follows `use` declarations (renames, groups, globs, re-exports),
//! child modules and local items across every crate in the declaration scope.
//! Privacy is ignored for a name written in a path or a `use`: the input
//! compiled, so it is visible from where it is written. A glob names nothing,
//! so what it brings in is limited to the names visible to the importing
//! module; `use super::*` still imports private items.
//!
//! `cfg` is not evaluated, so one name may have several declarations. A lookup
//! therefore returns every item the name may stand for, and only the end of a
//! resolution asks for one answer: declarations with the same path are one
//! item, anything else is [`Res::Ambiguous`].
//!
//! When a path cannot be resolved, a single fallback applies: the only
//! declared type with the same last segment, reported as
//! [`Resolution::Inferred`](crate::model::Resolution::Inferred). It is refused
//! when a glob that may supply the name reaches a crate outside the declaration
//! scope, because a same-named type may have come in through it: a glob in
//! scope for a name on its own, one of the module for a path into a module.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};

use syn::{Fields, Item, Stmt, UseTree, Visibility};

use crate::crate_tree::{has_cfg, is_cfg_test, item_attrs, Crate, ModId};

pub type DeclId = usize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeclKind {
    Struct,
    Enum,
    Union,
    Trait,
    TypeAlias,
}

/// A type declared somewhere in the declaration scope.
#[derive(Debug)]
pub struct Decl {
    pub krate: usize,
    pub module: ModId,
    /// Index into `Module::items`.
    pub item: usize,
    pub name: String,
    pub kind: DeclKind,
    /// Declared generic type parameters, in order.
    pub generics: Vec<String>,
    /// Positions of the const parameters among the type and const parameters.
    pub const_params: Vec<usize>,
}

/// Which names a lookup considers. `mod connect` and `fn connect` coexist in
/// one module: the last segment of a call path is a value, every segment in
/// front of it and every written type is a type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Namespace {
    Type,
    Value,
}

/// What a path resolves to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Res {
    Module(usize, ModId),
    /// The first of the declarations with one path; [`Index::seen_from`] lists
    /// the others.
    Decl(DeclId),
    /// `Enum::Variant`.
    Variant(DeclId, String),
    /// An item of the rsactor crate, by name. rsactor is never parsed;
    /// its public names are listed in [`RSACTOR_NAMES`].
    Rsactor(String),
    /// A `std`/`core`/`alloc` path (or a primitive), normalised to `std::`.
    Std(String),
    /// A path into a crate outside the declaration scope.
    External(String),
    /// A name of a scanned module that nothing visible there declares: a
    /// macro, an `include!` or a glob of a crate that is not parsed does.
    /// `path` is its full path, whichever way the source reaches it, and
    /// `krate` the crate of the module: a lib and a bin may share the path.
    Unseen {
        krate: usize,
        path: String,
        /// The fallback applies: only the last segment is not visible, and no
        /// glob may have brought it into the module from outside.
        guess: bool,
    },
    /// A local `fn`, `const` or `static`, by crate, module and name. Tracked
    /// so that a local `fn spawn()` is not mistaken for `rsactor::spawn`. The
    /// path alone would not do: a lib and a bin share the crate name. The
    /// module is the first of its `cfg` alternatives.
    Value(usize, ModId, String),
    /// An item declared inside the enclosing function body, or whatever is
    /// behind a loop of re-exports with too many ways through it.
    NotFollowed,
    /// Different items, each under a `cfg`.
    Ambiguous(Vec<Res>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub res: Res,
    /// Came from the last-segment fallback.
    pub inferred: bool,
}

/// Public names of the rsactor crate (`src/lib.rs` re-exports and items).
/// A glob from rsactor supplies exactly these names, which is why such a glob
/// does not block the fallback. Keep in sync with `src/lib.rs`.
pub const RSACTOR_NAMES: &[&str] = &[
    "Actor",
    "ActorControl",
    "ActorFailure",
    "ActorRef",
    "ActorResult",
    "ActorWeak",
    "AskHandler",
    "BoxFuture",
    "Channel",
    "DeadLetterReason",
    "Error",
    "FailurePhase",
    "Identity",
    "IdleSubscribeError",
    "Message",
    "MetricsSnapshot",
    "Operation",
    "Result",
    "SpawnOptions",
    "TellHandler",
    "WeakActorControl",
    "WeakAskHandler",
    "WeakTellHandler",
    "dead_letter_count",
    "message_handlers",
    "reset_dead_letter_count",
    "set_default_mailbox_capacity",
    "spawn",
    "spawn_with_mailbox_capacity",
    "spawn_with_options",
];

/// Names the std prelude puts in scope, with a canonical path so that `String`
/// and `std::string::String` produce the same key.
const STD_PRELUDE: &[(&str, &str)] = &[
    ("AsMut", "std::convert::AsMut"),
    ("AsRef", "std::convert::AsRef"),
    ("Box", "std::boxed::Box"),
    ("Clone", "std::clone::Clone"),
    ("Copy", "std::marker::Copy"),
    ("Default", "std::default::Default"),
    ("Drop", "std::ops::Drop"),
    ("Eq", "std::cmp::Eq"),
    ("Extend", "std::iter::Extend"),
    ("Fn", "std::ops::Fn"),
    ("FnMut", "std::ops::FnMut"),
    ("FnOnce", "std::ops::FnOnce"),
    ("From", "std::convert::From"),
    ("FromIterator", "std::iter::FromIterator"),
    ("Future", "std::future::Future"),
    ("Into", "std::convert::Into"),
    ("IntoFuture", "std::future::IntoFuture"),
    ("IntoIterator", "std::iter::IntoIterator"),
    ("Iterator", "std::iter::Iterator"),
    ("Option", "std::option::Option"),
    ("Ord", "std::cmp::Ord"),
    ("PartialEq", "std::cmp::PartialEq"),
    ("PartialOrd", "std::cmp::PartialOrd"),
    ("Result", "std::result::Result"),
    ("Send", "std::marker::Send"),
    ("Sized", "std::marker::Sized"),
    ("String", "std::string::String"),
    ("Sync", "std::marker::Sync"),
    ("ToOwned", "std::borrow::ToOwned"),
    ("ToString", "std::string::ToString"),
    ("TryFrom", "std::convert::TryFrom"),
    ("TryInto", "std::convert::TryInto"),
    ("Unpin", "std::marker::Unpin"),
    ("Vec", "std::vec::Vec"),
];

const PRIMITIVES: &[&str] = &[
    "bool", "char", "str", "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64",
    "u128", "usize", "f32", "f64",
];

/// Std types by the module that declares them: the generic ones the scanner
/// looks inside, and common ones that hold nothing. A glob from one of these
/// modules supplies these names; std is never parsed.
const STD_CONTAINERS: &[(&str, &[&str])] = &[
    ("std::cell", &["Cell", "LazyCell", "OnceCell", "RefCell"]),
    (
        "std::collections",
        &[
            "BTreeMap",
            "BTreeSet",
            "BinaryHeap",
            "HashMap",
            "HashSet",
            "LinkedList",
            "VecDeque",
        ],
    ),
    ("std::rc", &["Rc"]),
    (
        "std::sync",
        &["Arc", "LazyLock", "Mutex", "OnceLock", "RwLock"],
    ),
    (
        "std::sync::atomic",
        &[
            "AtomicBool",
            "AtomicI16",
            "AtomicI32",
            "AtomicI64",
            "AtomicI8",
            "AtomicIsize",
            "AtomicU16",
            "AtomicU32",
            "AtomicU64",
            "AtomicU8",
            "AtomicUsize",
        ],
    ),
    ("std::time", &["Duration", "Instant", "SystemTime"]),
];

/// Imports that one lookup follows. The answers inside a loop of re-exports
/// are not cached, so with two `cfg` alternatives at each step the ways through
/// it double with its length. Code that compiles stays far below the limit.
const MAX_FOLLOWED: usize = 1000;

/// One name a `use` declaration brings in, or an item declared in a function
/// body, which shadows names of the module around it in the same way. `cfg`
/// says that the declaration is under one, so it need not be there.
#[derive(Debug, Clone)]
pub enum Import {
    Named {
        alias: String,
        path: Vec<String>,
        leading_colon: bool,
        cfg: bool,
    },
    Glob {
        path: Vec<String>,
        leading_colon: bool,
        cfg: bool,
    },
    BlockItem {
        name: String,
        /// `None` for an item in both namespaces (a unit or tuple struct).
        ns: Option<Namespace>,
        cfg: bool,
    },
}

/// Two entries for one name are `cfg` alternatives.
#[derive(Debug, Default)]
struct Scope {
    types: HashMap<String, Vec<DeclId>>,
    /// `fn`, `const` and `static` names, with their index into `Module::items`.
    values: HashMap<String, Vec<usize>>,
    /// `use` declarations, each with the index of its item.
    imports: Vec<(usize, Import)>,
    /// What each glob in `imports` points at, by the same position. Empty
    /// while [`Index::settle_globs`] runs and for a path that does not resolve.
    glob_targets: Vec<Vec<Res>>,
    /// Declared types by item index.
    decls: HashMap<usize, DeclId>,
}

/// Where a path is written.
#[derive(Clone, Copy)]
struct Site<'b> {
    krate: usize,
    module: ModId,
    /// Items of the enclosing function body's blocks, innermost last.
    blocks: &'b [Vec<Import>],
    /// Off while a block-level glob's own path is resolved: following the
    /// other globs there would try them in every order.
    through_globs: bool,
    /// A `use` path starts at a crate or module, so an unknown first segment
    /// is a crate even when it stands alone.
    in_use: bool,
}

/// The declarations one scope has for a name, globs aside. Under any one `cfg` a
/// name is declared once per namespace, so a declaration that is there next to
/// another one is in the other namespace.
struct Explicit {
    ns: Namespace,
    /// Known to be in `ns`.
    settled: Vec<Res>,
    /// One of `settled` is there under every `cfg`.
    settled_always: bool,
    /// Items of crates that are not parsed, which may be in the other
    /// namespace, and whether each is under a `cfg`.
    unsettled: Vec<(Vec<Res>, bool)>,
}

impl Explicit {
    fn new(ns: Namespace) -> Explicit {
        Explicit {
            ns,
            settled: Vec::new(),
            settled_always: false,
            unsettled: Vec::new(),
        }
    }

    fn add(&mut self, mut found: Vec<Res>, cfg: bool) {
        // `use anyhow::{anyhow, Result};` imports a macro. As a module it would
        // make `anyhow::Result` another type than in a file without it.
        if self.ns == Namespace::Type {
            found.retain(|res| !matches!(res, Res::External(path) if repeats_its_parent(path)));
        }
        if found.is_empty() {
            return;
        }
        if found.iter().any(|res| self.ns.settles(res)) {
            self.settled_always |= !cfg;
            extend_new(&mut self.settled, found);
        } else {
            self.unsettled.push((found, cfg));
        }
    }

    /// The candidates, and whether they hide the scopes further out. An
    /// unsettled one is out if it is always there next to a settled one. It is
    /// also out if a settled one is always there: `mod error;` and
    /// `#[cfg(..)] use tracing::error;`.
    fn finish(self) -> (Vec<Res>, bool) {
        let any_settled = !self.settled.is_empty();
        let mut found = self.settled;
        let mut always = self.settled_always;
        for (more, cfg) in self.unsettled {
            if !self.settled_always && (cfg || !any_settled) {
                extend_new(&mut found, more);
                always |= !cfg;
            }
        }
        (found, always)
    }
}

/// Answers that do not change once the glob targets are fixed. Without them a
/// chain of re-exports with two `cfg` alternatives each would be followed once
/// for every combination.
#[derive(Default)]
struct Cache {
    names: HashMap<(usize, ModId, Namespace), HashMap<String, Vec<Res>>>,
    outside: HashMap<(usize, ModId), bool>,
}

/// Where a searched name has to be visible.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Viewer {
    /// The name is written in a path: the input compiled, so it is visible.
    Path,
    /// In a module of a crate: the innermost one that encloses every module
    /// whose glob led here.
    Module(usize, ModId),
    /// In several crates.
    Crates,
}

/// The search for one name through the globs of several modules.
struct GlobWalk {
    viewer: Viewer,
    /// Modules already searched for a viewer; globs may form cycles and
    /// diamonds. A second path may see more of a module than the first.
    visited: HashSet<(usize, ModId, Viewer)>,
}

impl GlobWalk {
    fn new(viewer: Viewer) -> GlobWalk {
        GlobWalk {
            viewer,
            visited: HashSet::new(),
        }
    }
}

/// The name index over all loaded crates.
pub struct Index<'a> {
    pub crates: &'a [Crate],
    pub decls: Vec<Decl>,
    scopes: Vec<Vec<Scope>>,
    /// The first declaration with the same path, for every declaration. A type
    /// alias and a type that is not one stay apart, because nothing said about
    /// one holds for the other.
    first_decl: Vec<DeclId>,
    /// All declarations with one path, by the first of them.
    same_path: HashMap<DeclId, Vec<DeclId>>,
    /// The first module with the same path, for every module of every crate.
    first_module: Vec<Vec<ModId>>,
    /// Lib crates in the declaration scope, by name. Nothing can name a bin or
    /// an example in a path.
    crate_by_name: HashMap<String, usize>,
    /// First declarations only, without the aliases of [`is_reexport`].
    by_last_segment: HashMap<String, Vec<DeclId>>,
    /// Named imports being followed, by address: `use a::a;` must not find
    /// itself when it looks for its own first segment.
    active: RefCell<Vec<*const Import>>,
    /// Type aliases being expanded; `cfg` alternatives could form a loop.
    pub(crate) expanding: RefCell<Vec<DeclId>>,
    /// Imports followed since `active` was last empty.
    followed: Cell<usize>,
    /// The lowest position in `active`, counted from 1, of an import the
    /// current lookup met again. If the lookup did not start that import
    /// itself, its answer holds only here and now. 0 for an answer that holds
    /// for no lookup.
    cut: Cell<usize>,
    cache: RefCell<Cache>,
    /// Every glob has its target, so a `use` path with an unknown root is an
    /// external crate and not a name some glob has yet to supply.
    globs_settled: bool,
}

impl<'a> Index<'a> {
    pub fn build(crates: &'a [Crate]) -> Index<'a> {
        let mut decls = Vec::new();
        let mut scopes = Vec::new();
        let mut crate_by_name: HashMap<String, usize> = HashMap::new();
        let mut by_last_segment: HashMap<String, Vec<DeclId>> = HashMap::new();
        let mut first_decl = Vec::new();
        let mut same_path: HashMap<DeclId, Vec<DeclId>> = HashMap::new();
        let mut first_module = Vec::new();

        for (c, krate) in crates.iter().enumerate() {
            if krate.spec.target.starts_with("lib:") {
                crate_by_name.entry(krate.spec.name.clone()).or_insert(c);
            }

            let mut crate_scopes = Vec::new();
            let mut modules: HashMap<&[String], ModId> = HashMap::new();
            let mut firsts: Vec<ModId> = Vec::new();
            let mut declared: HashMap<(ModId, String, bool), DeclId> = HashMap::new();
            for (m, module) in krate.modules.iter().enumerate() {
                let first_of = *modules.entry(&module.path).or_insert(m);
                firsts.push(first_of);
                let mut scope = Scope::default();
                for (i, item) in module.items.iter().enumerate() {
                    if let Some((name, kind, generics)) = declared_type(item) {
                        let id = decls.len();
                        decls.push(Decl {
                            krate: c,
                            module: m,
                            item: i,
                            name: name.clone(),
                            kind,
                            generics: type_params(generics),
                            const_params: const_params(generics),
                        });
                        let key = (first_of, name.clone(), kind == DeclKind::TypeAlias);
                        let first = *declared.entry(key).or_insert(id);
                        if first == id && !is_reexport(item) {
                            by_last_segment.entry(name.clone()).or_default().push(id);
                        }
                        first_decl.push(first);
                        same_path.entry(first).or_default().push(id);
                        scope.types.entry(name).or_default().push(id);
                        scope.decls.insert(i, id);
                    }
                    let value = match item {
                        Item::Fn(f) => Some(&f.sig.ident),
                        Item::Const(c) => Some(&c.ident),
                        Item::Static(s) => Some(&s.ident),
                        _ => None,
                    };
                    if let Some(ident) = value {
                        scope.values.entry(ident.to_string()).or_default().push(i);
                    }
                    if let Item::Use(item_use) = item {
                        let imports = imports_of(item_use);
                        scope.imports.extend(imports.into_iter().map(|u| (i, u)));
                    }
                }
                scope.glob_targets = vec![Vec::new(); scope.imports.len()];
                crate_scopes.push(scope);
            }
            scopes.push(crate_scopes);
            first_module.push(firsts);
        }

        let mut index = Index {
            crates,
            decls,
            scopes,
            first_decl,
            same_path,
            first_module,
            crate_by_name,
            by_last_segment,
            active: RefCell::new(Vec::new()),
            expanding: RefCell::new(Vec::new()),
            followed: Cell::new(0),
            cut: Cell::new(usize::MAX),
            cache: RefCell::default(),
            globs_settled: false,
        };
        index.settle_globs();
        index
    }

    /// Resolves the path of every module-level glob once, before any lookup
    /// relies on it. A glob path may itself start at a name another glob
    /// supplies, so unresolved ones are retried as long as a round adds a
    /// target. What is left then starts at no known name: an external crate.
    ///
    /// Following glob paths during each lookup instead would try the external
    /// ones in every order, which is factorial in their number.
    fn settle_globs(&mut self) {
        let mut pending: Vec<(usize, ModId, usize)> = Vec::new();
        for (c, scopes) in self.scopes.iter().enumerate() {
            for (m, scope) in scopes.iter().enumerate() {
                for (i, (_, import)) in scope.imports.iter().enumerate() {
                    if matches!(import, Import::Glob { .. }) {
                        pending.push((c, m, i));
                    }
                }
            }
        }
        loop {
            let mut found = Vec::new();
            pending.retain(|&(c, m, i)| {
                let Import::Glob {
                    path,
                    leading_colon,
                    ..
                } = &self.scopes[c][m].imports[i].1
                else {
                    return false;
                };
                let targets = self.use_targets(c, m, path, *leading_colon, Namespace::Type);
                if targets.is_empty() {
                    return true;
                }
                found.push((c, m, i, targets));
                false
            });
            if found.is_empty() {
                if self.globs_settled {
                    return;
                }
                self.globs_settled = true;
            }
            for (c, m, i, targets) in found {
                self.scopes[c][m].glob_targets[i] = targets;
            }
            *self.cache.get_mut() = Cache::default();
        }
    }

    /// Full path of a declared type, e.g. `app::router::Router`.
    pub fn decl_path(&self, id: DeclId) -> String {
        let decl = &self.decls[id];
        let mut path = self.crates[decl.krate].module_path(decl.module);
        path.push(decl.name.clone());
        path.join("::")
    }

    pub fn decl_item(&self, id: DeclId) -> &Item {
        let decl = &self.decls[id];
        &self.crates[decl.krate].modules[decl.module].items[decl.item]
    }

    /// The type item `item` (an index into `Module::items`) declares.
    pub fn decl_at(&self, krate: usize, module: ModId, item: usize) -> Option<DeclId> {
        self.scopes[krate][module].decls.get(&item).copied()
    }

    /// Every declaration of the crate with the same path as `id`, `id`
    /// included: `cfg` alternatives of one type, or of the module around it.
    pub fn alternatives(&self, id: DeclId) -> &[DeclId] {
        &self.same_path[&self.first_decl[id]]
    }

    /// The [`alternatives`](Index::alternatives) that code in `(krate, module)`
    /// may refer to: inside one `cfg` branch of a module, those of the other
    /// branches are not there.
    pub fn seen_from(&self, id: DeclId, krate: usize, module: ModId) -> Vec<DeclId> {
        let all = self.alternatives(id);
        let near: Vec<DeclId> = all
            .iter()
            .copied()
            .filter(|&other| {
                let other = &self.decls[other];
                other.krate != krate || !self.apart(krate, other.module, module)
            })
            .collect();
        if near.is_empty() {
            all.to_vec()
        } else {
            near
        }
    }

    /// The module that stands for all modules of the crate with this path in
    /// [`Res::Value`].
    pub fn first_module(&self, krate: usize, module: ModId) -> ModId {
        self.first_module[krate][module]
    }

    /// Whether two modules of a crate are in `cfg` alternatives of one module:
    /// their paths from the crate root part at two modules of one name.
    pub fn apart(&self, krate: usize, a: ModId, b: ModId) -> bool {
        let from_root = |module| {
            let mut chain: Vec<ModId> = self.enclosing(krate, module).collect();
            chain.reverse();
            chain
        };
        let first = &self.first_module[krate];
        from_root(a)
            .into_iter()
            .zip(from_root(b))
            .find(|(a, b)| a != b)
            .is_some_and(|(a, b)| first[a] == first[b])
    }

    /// What `type A = ..;` stands for in `(krate, module)` when it names
    /// another type, through a chain of aliases. `None` for any other target
    /// (a tuple, `<T as X>::Y`).
    pub fn alias_target(&self, id: DeclId, krate: usize, module: ModId) -> Option<Resolved> {
        if self.expanding.borrow().contains(&id) {
            self.cut.set(0);
            return None;
        }
        self.expanding.borrow_mut().push(id);
        let found = self.follow_aliases(self.seen_from(id, krate, module));
        self.expanding.borrow_mut().pop();
        found
    }

    /// `aliases` is extended with every alias the targets lead to, each once,
    /// so a loop ends and alternatives are not combined.
    fn follow_aliases(&self, mut aliases: Vec<DeclId>) -> Option<Resolved> {
        let mut found = Vec::new();
        let mut inferred = false;
        let mut next = 0;
        while let Some(&id) = aliases.get(next) {
            next += 1;
            let decl = &self.decls[id];
            let Item::Type(alias) = self.decl_item(id) else {
                return None;
            };
            let syn::Type::Path(target) = &*alias.ty else {
                return None;
            };
            if target.qself.is_some() {
                return None;
            }
            let resolved = self.resolve_path(decl.krate, decl.module, &target.path)?;
            inferred |= resolved.inferred;
            for res in resolved.res.candidates() {
                match res {
                    Res::Decl(id) if self.decls[*id].kind == DeclKind::TypeAlias => {
                        extend_new(&mut aliases, self.seen_from(*id, decl.krate, decl.module));
                    }
                    res => extend_new(&mut found, vec![res.clone()]),
                }
            }
        }
        let res = settle(found)?;
        Some(Resolved { res, inferred })
    }

    /// Resolves a type path written in module `(krate, module)`, with the
    /// last-segment fallback.
    pub fn resolve_path(&self, krate: usize, module: ModId, path: &syn::Path) -> Option<Resolved> {
        self.resolve_path_scoped(krate, module, path, &[])
    }

    /// Like [`Index::resolve_path`], but `use` declarations written inside
    /// the enclosing function body (`blocks`, innermost last) are consulted
    /// first. Rust makes a block-level `use` visible in the whole block.
    pub fn resolve_path_scoped(
        &self,
        krate: usize,
        module: ModId,
        path: &syn::Path,
        blocks: &[Vec<Import>],
    ) -> Option<Resolved> {
        let segments: Vec<String> = path.segments.iter().map(|s| s.ident.to_string()).collect();
        self.resolve_segments_scoped(
            krate,
            module,
            &segments,
            path.leading_colon.is_some(),
            Namespace::Type,
            blocks,
        )
    }

    /// Resolves a path whose last segment is looked up in `ns`.
    pub fn resolve_segments_scoped(
        &self,
        krate: usize,
        module: ModId,
        segments: &[String],
        leading_colon: bool,
        ns: Namespace,
        blocks: &[Vec<Import>],
    ) -> Option<Resolved> {
        let (first, rest) = segments.split_first()?;
        // Only the caller knows what `Self` is.
        if first == "Self" {
            return None;
        }
        let site = Site {
            krate,
            module,
            blocks,
            through_globs: true,
            in_use: false,
        };
        let res = match settle(self.targets(site, segments, leading_colon, ns)) {
            Some(Res::Unseen { krate, path, guess }) => {
                // The path says which module has the name, so the globs around
                // the path do not matter. `guess` covers those of that module.
                let inferred = guess.then(|| self.only_declared(last_segment(&path)));
                return inferred.flatten().or(Some(Resolved {
                    res: Res::Unseen { krate, path, guess },
                    inferred: false,
                }));
            }
            // `Job::new` is an associated item, not a type named `new`.
            None if !rest.is_empty() => return None,
            None => return self.fallback(site, first),
            Some(res) => res,
        };
        // `use std::str;` does not hide the primitive in a type.
        let std_module = format!("std::{first}");
        let is_module = matches!(&res, Res::Module(..))
            || matches!(&res, Res::Std(path) if *path == std_module);
        if rest.is_empty() && is_module && PRIMITIVES.contains(&first.as_str()) {
            return Some(Resolved {
                res: Res::Std(first.clone()),
                inferred: false,
            });
        }
        let inferred = matches!(res, Res::Decl(_) | Res::Variant(..))
            && !leading_colon
            && !is_relative(first)
            && self.may_be_hidden(site, first, ns.of_first(rest));
        Some(Resolved { res, inferred })
    }

    /// Whether a glob of a crate that is not parsed, in a block further in
    /// than the declaration of `name`, may bring in another `name`.
    fn may_be_hidden(&self, site: Site, name: &str, ns: Namespace) -> bool {
        (0..site.blocks.len()).any(|depth| {
            self.block_targets(site, depth).iter().any(|targets| {
                let std = !targets.is_empty() && targets.iter().all(|t| matches!(t, Res::Std(_)));
                !std && self.reach_outside(targets, &mut HashSet::new())
            }) && !self.in_blocks(site, name, ns, depth).1
        })
    }

    /// The only declared type with the name `last`, unless a glob in scope may
    /// have brought in another one.
    fn fallback(&self, site: Site, last: &str) -> Option<Resolved> {
        let in_blocks = (0..site.blocks.len()).any(|depth| {
            let globs = self.block_targets(site, depth);
            globs
                .iter()
                .any(|targets| self.reach_outside(targets, &mut HashSet::new()))
        });
        if in_blocks || self.glob_reaches_outside(site.krate, site.module) {
            return None;
        }
        self.only_declared(last)
    }

    fn only_declared(&self, last: &str) -> Option<Resolved> {
        match self.by_last_segment.get(last).map(Vec::as_slice) {
            Some([only]) => Some(Resolved {
                res: Res::Decl(*only),
                inferred: true,
            }),
            _ => None,
        }
    }

    /// Everything the path may stand for: the union over the `cfg`
    /// alternatives of each segment.
    fn targets(&self, site: Site, path: &[String], leading_colon: bool, ns: Namespace) -> Vec<Res> {
        let Some((first, rest)) = path.split_first() else {
            return Vec::new();
        };
        let lone = rest.is_empty();
        let mut found = self.roots(site, first, leading_colon, ns.of_first(rest), lone);
        for (i, segment) in rest.iter().enumerate() {
            found = self.step_all(site, &found, segment, ns.of_first(&rest[i + 1..]));
        }
        found
    }

    /// [`Index::targets`] of a module-level `use` path.
    fn use_targets(
        &self,
        krate: usize,
        module: ModId,
        path: &[String],
        leading_colon: bool,
        ns: Namespace,
    ) -> Vec<Res> {
        let site = Site {
            krate,
            module,
            blocks: &[],
            through_globs: true,
            in_use: true,
        };
        self.targets(site, path, leading_colon, ns)
    }

    /// What each glob of the block at `depth` points at. A `use` sees its own
    /// block and the ones around it.
    fn block_targets(&self, site: Site, depth: usize) -> Vec<Vec<Res>> {
        let site = Site {
            blocks: &site.blocks[..=depth],
            through_globs: false,
            in_use: true,
            ..site
        };
        let globs = site.blocks[depth].iter().filter_map(|import| match import {
            Import::Glob {
                path,
                leading_colon,
                ..
            } => Some(self.targets(site, path, *leading_colon, Namespace::Type)),
            _ => None,
        });
        globs.collect()
    }

    /// What the first segment of a path stands for.
    fn roots(
        &self,
        site: Site,
        first: &str,
        leading_colon: bool,
        ns: Namespace,
        lone: bool,
    ) -> Vec<Res> {
        let Site { krate, module, .. } = site;
        if !leading_colon {
            match first {
                "crate" => return vec![Res::Module(krate, 0)],
                "self" => return vec![Res::Module(krate, module)],
                "super" => return self.parent(krate, module),
                _ => {}
            }
            let (mut found, hides) = self.in_blocks(site, first, ns, 0);
            if !hides {
                extend_new(&mut found, self.lookup(krate, module, first, ns));
            }
            if !found.is_empty() {
                return found;
            }
        }
        if let Some(root) = self.extern_root(krate, first) {
            return vec![root];
        }
        if let Some(res) = prelude(first).filter(|_| !leading_colon) {
            return vec![res];
        }
        // `tokio::task::JoinHandle` with no `use`: a path rooted at a name
        // that is neither in scope nor a known crate is an external crate.
        if self.globs_settled && (site.in_use || leading_colon || !lone) {
            return vec![Res::External(first.to_string())];
        }
        Vec::new()
    }

    /// Looks `name` up among the items of the enclosing blocks, innermost
    /// first, down to the one at `outermost`. The flag says that the module
    /// around them cannot supply it any more.
    fn in_blocks(
        &self,
        site: Site,
        name: &str,
        ns: Namespace,
        outermost: usize,
    ) -> (Vec<Res>, bool) {
        let mut found = Vec::new();
        for depth in (outermost..site.blocks.len()).rev() {
            let imports = &site.blocks[depth];
            // A `use` sees its own block and the ones around it.
            let inner = Site {
                blocks: &site.blocks[..=depth],
                in_use: true,
                ..site
            };
            let mut explicit = Explicit::new(ns);
            for import in imports {
                match import {
                    Import::BlockItem {
                        name: item,
                        ns: of,
                        cfg,
                    } if item == name && of.is_none_or(|of| of == ns) => {
                        explicit.add(vec![Res::NotFollowed], *cfg);
                    }
                    Import::Named {
                        alias,
                        path,
                        leading_colon,
                        cfg,
                    } if alias == name => {
                        let targets =
                            self.follow(import, || self.targets(inner, path, *leading_colon, ns));
                        explicit.add(targets, *cfg);
                    }
                    _ => {}
                }
            }
            let (more, mut hides) = explicit.finish();
            extend_new(&mut found, more);
            if !hides && site.through_globs {
                let globs = imports.iter().filter_map(|import| match import {
                    Import::Glob { cfg, .. } => Some(*cfg),
                    _ => None,
                });
                for (cfg, targets) in globs.zip(self.block_targets(site, depth)) {
                    for target in targets {
                        let mut walk = GlobWalk::new(Viewer::Module(site.krate, site.module));
                        let more = self.glob_member(&target, name, ns, &mut walk);
                        hides |= !cfg && !more.is_empty();
                        extend_new(&mut found, more);
                    }
                }
            }
            if hides {
                return (found, true);
            }
        }
        (found, false)
    }

    /// Path roots that are crate names: declaration-scope crates, rsactor,
    /// std, under the name the crate `krate` writes for them.
    fn extern_root(&self, krate: usize, name: &str) -> Option<Res> {
        let renames = &self.crates[krate].spec.renames;
        // `rsactor = { package = "fork" }` is still used as rsactor.
        let name = match renames.get(name) {
            Some(original) if name != "rsactor" => original,
            _ => name,
        };
        if let Some(&c) = self.crate_by_name.get(name) {
            return Some(Res::Module(c, 0));
        }
        match name {
            "rsactor" => Some(Res::Rsactor(String::new())),
            "std" | "core" | "alloc" => Some(Res::Std("std".to_string())),
            _ => None,
        }
    }

    /// Follows one more segment from each of `from`.
    fn step_all(&self, site: Site, from: &[Res], segment: &str, ns: Namespace) -> Vec<Res> {
        let mut found = Vec::new();
        // Paths that one of the `cfg` alternatives of a module declares. The
        // others need not: code that uses the name may be under the same `cfg`.
        let mut declared = Vec::new();
        for res in from {
            let more = self.step(site, res, segment, ns);
            if let Res::Module(c, m) = res {
                if !more.is_empty() && !more.iter().any(|r| matches!(r, Res::Unseen { .. })) {
                    declared.push(self.path_in(*c, *m, segment));
                }
            }
            extend_new(&mut found, more);
        }
        found.retain(|res| match res {
            Res::Unseen { path, .. } => !declared.contains(path),
            // `crate::sys::..` in one `cfg` alternative of `sys` is that one.
            Res::Module(c, m) => *c != site.krate || !self.apart(*c, *m, site.module),
            _ => true,
        });
        found
    }

    fn step(&self, site: Site, res: &Res, segment: &str, ns: Namespace) -> Vec<Res> {
        match res {
            Res::Module(c, m) => match segment {
                "super" => self.parent(*c, *m),
                "self" => vec![res.clone()],
                _ => {
                    let found = self.lookup(*c, *m, segment, ns);
                    if found.is_empty() {
                        self.unseen(*c, *m, segment, ns)
                    } else {
                        found
                    }
                }
            },
            Res::Decl(id) => {
                let of_kind = |kind| {
                    let mut all = self.alternatives(*id).iter();
                    all.any(|&id| self.decls[id].kind == kind)
                };
                if of_kind(DeclKind::Enum) {
                    return vec![Res::Variant(*id, segment.to_string())];
                }
                if !of_kind(DeclKind::TypeAlias) {
                    return Vec::new();
                }
                // `Alias::Variant`. An inferred target cannot be marked here.
                match self.alias_target(*id, site.krate, site.module) {
                    Some(target) if !target.inferred => {
                        self.step_all(site, target.res.candidates(), segment, ns)
                    }
                    _ => Vec::new(),
                }
            }
            Res::Rsactor(_) => vec![Res::Rsactor(segment.to_string())],
            Res::Std(prefix) => vec![Res::Std(format!("{prefix}::{segment}"))],
            Res::External(prefix) => vec![Res::External(format!("{prefix}::{segment}"))],
            Res::Unseen { krate, path, .. } => vec![Res::Unseen {
                krate: *krate,
                path: format!("{path}::{segment}"),
                guess: false,
            }],
            Res::NotFollowed => vec![Res::NotFollowed],
            Res::Variant(..) | Res::Value(..) | Res::Ambiguous(_) => Vec::new(),
        }
    }

    fn parent(&self, krate: usize, module: ModId) -> Vec<Res> {
        let parent = self.crates[krate].modules[module].parent;
        parent.map(|m| Res::Module(krate, m)).into_iter().collect()
    }

    fn path_in(&self, krate: usize, module: ModId, name: &str) -> String {
        let mut path = self.crates[krate].module_path(module);
        path.push(name.to_string());
        path.join("::")
    }

    /// `name` in a scanned module that shows no declaration of it. Nothing if
    /// it is a name of the other namespace only.
    fn unseen(&self, krate: usize, module: ModId, name: &str, ns: Namespace) -> Vec<Res> {
        if !self.globs_settled || !self.lookup(krate, module, name, ns.other()).is_empty() {
            return Vec::new();
        }
        vec![Res::Unseen {
            krate,
            path: self.path_in(krate, module, name),
            guess: !self.glob_reaches_outside(krate, module),
        }]
    }

    /// Looks `name` up inside one module: child modules, local items, named
    /// imports, then globs (an explicit name shadows a glob, as in Rust).
    fn lookup(&self, krate: usize, module: ModId, name: &str, ns: Namespace) -> Vec<Res> {
        let key = (krate, module, ns);
        let known = |cache: &Cache| cache.names.get(&key)?.get(name).cloned();
        if let Some(found) = known(&self.cache.borrow()) {
            return found;
        }
        let depth = self.active.borrow().len();
        let outer = self.cut.replace(usize::MAX);
        let mut walk = GlobWalk::new(Viewer::Path);
        let found = self.search(krate, module, name, ns, &mut walk);
        if self.cut.get() > depth {
            let mut cache = self.cache.borrow_mut();
            let names = cache.names.entry(key).or_default();
            names.insert(name.to_string(), found.clone());
        }
        self.cut.set(self.cut.get().min(outer));
        found
    }

    /// [`Index::lookup`] as one stop of a walk through globs: names that the
    /// viewer does not see are passed over.
    fn search(
        &self,
        krate: usize,
        module: ModId,
        name: &str,
        ns: Namespace,
        walk: &mut GlobWalk,
    ) -> Vec<Res> {
        let viewer = walk.viewer;
        if !walk.visited.insert((krate, module, viewer)) {
            return Vec::new();
        }
        let modules = &self.crates[krate].modules;
        let items = &modules[module].items;
        let scope = &self.scopes[krate][module];
        let visible = |vis: &Visibility| self.is_visible(krate, module, vis, viewer);

        let mut explicit = Explicit::new(ns);
        if ns == Namespace::Type {
            for &child in modules[module].children.get(name).into_iter().flatten() {
                if visible(&modules[child].vis) {
                    explicit.add(vec![Res::Module(krate, child)], modules[child].cfg);
                }
            }
        }
        for &id in scope.types.get(name).into_iter().flatten() {
            let item = &items[self.decls[id].item];
            if (ns == Namespace::Type || has_constructor(item)) && visible(item_vis(item)) {
                let first = Res::Decl(self.first_decl[id]);
                explicit.add(vec![first], has_cfg(item_attrs(item)));
            }
        }
        if ns == Namespace::Value {
            for &item in scope.values.get(name).into_iter().flatten() {
                if visible(item_vis(&items[item])) {
                    let first = self.first_module(krate, module);
                    let value = Res::Value(krate, first, name.to_string());
                    explicit.add(vec![value], has_cfg(item_attrs(&items[item])));
                }
            }
        }
        for (item, import) in &scope.imports {
            if let Import::Named {
                alias,
                path,
                leading_colon,
                cfg,
            } = import
            {
                if alias != name || self.is_active(import) || !visible(item_vis(&items[*item])) {
                    continue;
                }
                let targets = self.follow(import, || {
                    self.use_targets(krate, module, path, *leading_colon, ns)
                });
                // It may turn out to be an external crate; until then a glob
                // must not supply the name instead.
                if targets.is_empty() && !self.globs_settled {
                    return Vec::new();
                }
                explicit.add(targets, *cfg);
            }
        }
        let (mut found, hides) = explicit.finish();
        if hides {
            return found;
        }
        walk.viewer = self.viewer_through(viewer, krate, module);
        for ((item, _), targets) in scope.imports.iter().zip(&scope.glob_targets) {
            if visible(item_vis(&items[*item])) {
                for target in targets {
                    extend_new(&mut found, self.glob_member(target, name, ns, walk));
                }
            }
        }
        walk.viewer = viewer;
        found
    }

    /// Who has to see a name that `viewer` gets through a glob of `module`.
    fn viewer_through(&self, viewer: Viewer, krate: usize, module: ModId) -> Viewer {
        match viewer {
            Viewer::Path => Viewer::Module(krate, module),
            Viewer::Module(c, m) if c == krate => {
                let common = self
                    .enclosing(krate, m)
                    .find(|&outer| self.enclosing(krate, module).any(|n| n == outer));
                Viewer::Module(krate, common.unwrap_or(0))
            }
            _ => Viewer::Crates,
        }
    }

    /// `module` and the modules around it, up to the crate root.
    fn enclosing(&self, krate: usize, module: ModId) -> impl Iterator<Item = ModId> + '_ {
        let modules = &self.crates[krate].modules;
        std::iter::successors(Some(module), move |&m| modules[m].parent)
    }

    /// `name` as supplied by `use <target>::*`. Whatever the target is, only
    /// names it is known to have: a name taken from the wrong glob would hide
    /// the right one.
    fn glob_member(
        &self,
        target: &Res,
        name: &str,
        ns: Namespace,
        walk: &mut GlobWalk,
    ) -> Vec<Res> {
        match target {
            Res::Module(c, m) => return self.search(*c, *m, name, ns, walk),
            Res::Decl(id) if self.has_variant(*id, name) => {
                return vec![Res::Variant(*id, name.to_string())];
            }
            Res::Rsactor(root) if root.is_empty() && RSACTOR_NAMES.contains(&name) => {
                let res = Res::Rsactor(name.to_string());
                if ns.settles(&res) {
                    return vec![res];
                }
            }
            Res::Std(module) => {
                let supplied = STD_CONTAINERS
                    .iter()
                    .any(|(path, names)| path == module && names.contains(&name));
                if supplied {
                    return vec![Res::Std(format!("{module}::{name}"))];
                }
            }
            _ => {}
        }
        Vec::new()
    }

    /// `Enum::Name` is a variant only if the enum declares `Name`; otherwise
    /// it is an associated item (`Enum::new()`).
    pub fn has_variant(&self, id: DeclId, name: &str) -> bool {
        self.alternatives(id)
            .iter()
            .any(|&id| match self.decl_item(id) {
                Item::Enum(e) => e.variants.iter().any(|v| v.ident == name),
                _ => false,
            })
    }

    /// Whether `viewer` sees an item of `(krate, module)` declared with `vis`.
    fn is_visible(&self, krate: usize, module: ModId, vis: &Visibility, viewer: Viewer) -> bool {
        let from = match viewer {
            Viewer::Path => return true,
            Viewer::Module(c, m) if c == krate => Some(m),
            _ => None,
        };
        let modules = &self.crates[krate].modules;
        let scope = match vis {
            Visibility::Public(_) => return true,
            Visibility::Inherited => module,
            // `pub(crate)`, `pub(super)`, `pub(in crate::a)`: always an
            // enclosing module. The crate root if it cannot be followed.
            Visibility::Restricted(restricted) => restricted
                .path
                .segments
                .iter()
                .try_fold(module, |at, segment| {
                    match segment.ident.to_string().as_str() {
                        "crate" => Some(0),
                        "self" => Some(at),
                        "super" => modules[at].parent,
                        name => modules[at]
                            .children
                            .get(name)?
                            .iter()
                            .copied()
                            .find(|&child| self.enclosing(krate, module).any(|m| m == child)),
                    }
                })
                .unwrap_or(0),
        };
        from.is_some_and(|from| self.enclosing(krate, from).any(|outer| outer == scope))
    }

    fn is_active(&self, import: &Import) -> bool {
        let address: *const Import = import;
        let position = self.active.borrow().iter().position(|&a| a == address);
        if let Some(position) = position {
            self.cut.set(self.cut.get().min(position + 1));
        }
        position.is_some()
    }

    /// Runs `resolve` for the path of `import`, unless that is already going
    /// on further up.
    fn follow(&self, import: &Import, resolve: impl FnOnce() -> Vec<Res>) -> Vec<Res> {
        if self.is_active(import) {
            return Vec::new();
        }
        if self.active.borrow().is_empty() {
            self.followed.set(0);
        }
        self.followed.set(self.followed.get() + 1);
        if self.followed.get() > MAX_FOLLOWED {
            self.cut.set(0);
            return vec![Res::NotFollowed];
        }
        self.active.borrow_mut().push(import);
        let found = resolve();
        self.active.borrow_mut().pop();
        found
    }

    /// Whether any glob reachable from this module's scope (directly or
    /// through globs of other in-scope modules) leads outside the declaration
    /// scope. An unresolvable glob target counts as outside.
    pub fn glob_reaches_outside(&self, krate: usize, module: ModId) -> bool {
        let known = self.cache.borrow().outside.get(&(krate, module)).copied();
        known.unwrap_or_else(|| {
            let outside = self.globs_outside(krate, module, &mut HashSet::new());
            let mut cache = self.cache.borrow_mut();
            cache.outside.insert((krate, module), outside);
            outside
        })
    }

    fn globs_outside(
        &self,
        krate: usize,
        module: ModId,
        visited: &mut HashSet<(usize, ModId)>,
    ) -> bool {
        if !visited.insert((krate, module)) {
            return false;
        }
        let scope = &self.scopes[krate][module];
        scope
            .imports
            .iter()
            .zip(&scope.glob_targets)
            .filter(|((_, import), _)| matches!(import, Import::Glob { .. }))
            .any(|(_, targets)| self.reach_outside(targets, visited))
    }

    /// `targets` are those of one glob.
    fn reach_outside(&self, targets: &[Res], visited: &mut HashSet<(usize, ModId)>) -> bool {
        targets.is_empty()
            || targets.iter().any(|target| match target {
                Res::Module(c, m) => self.globs_outside(*c, *m, visited),
                Res::Rsactor(_) | Res::Decl(_) => false,
                _ => true,
            })
    }
}

impl Res {
    /// The items it may stand for.
    pub fn candidates(&self) -> &[Res] {
        match self {
            Res::Ambiguous(all) => all,
            one => std::slice::from_ref(one),
        }
    }
}

/// The one answer of a lookup, if it found anything.
fn settle(found: Vec<Res>) -> Option<Res> {
    let [first, rest @ ..] = found.as_slice() else {
        return None;
    };
    if rest.is_empty() {
        return Some(first.clone());
    }
    // `std::sync::Arc` or `loom::sync::Arc`: made to stand in for each other.
    let unparsed = |res: &Res| match res {
        Res::Std(path) | Res::External(path) => Some(last_segment(path).to_string()),
        _ => None,
    };
    let name = unparsed(first);
    if name.is_some() && rest.iter().all(|res| unparsed(res) == name) {
        if let Some(std) = found.iter().find(|res| matches!(res, Res::Std(_))) {
            return Some(std.clone());
        }
    }
    Some(Res::Ambiguous(found))
}

pub fn last_segment(path: &str) -> &str {
    path.rsplit("::").next().unwrap_or(path)
}

/// `anyhow::anyhow`, `color_eyre::eyre::eyre`: taken for a macro named like the
/// crate or module that has it.
fn repeats_its_parent(path: &str) -> bool {
    let mut back = path.rsplit("::");
    let last = back.next();
    back.next().is_some_and(|parent| Some(parent) == last)
}

fn extend_new<T: PartialEq>(found: &mut Vec<T>, more: Vec<T>) {
    for one in more {
        if !found.contains(&one) {
            found.push(one);
        }
    }
}

impl Namespace {
    fn other(self) -> Namespace {
        match self {
            Namespace::Type => Namespace::Value,
            Namespace::Value => Namespace::Type,
        }
    }

    /// Where the segment in front of `rest` is looked up: only the last
    /// segment of a path can be a value.
    fn of_first(self, rest: &[String]) -> Namespace {
        if rest.is_empty() {
            self
        } else {
            Namespace::Type
        }
    }

    /// Whether `res` is known to belong to this namespace. An item of a crate
    /// that is not parsed may belong to either, and rsactor's functions are
    /// the lower-case ones among its names.
    fn settles(self, res: &Res) -> bool {
        match res {
            Res::Std(_) | Res::External(_) | Res::Unseen { .. } => false,
            Res::Rsactor(name) => {
                name.starts_with(|c: char| c.is_lowercase()) == (self == Namespace::Value)
            }
            _ => true,
        }
    }
}

fn is_relative(segment: &str) -> bool {
    matches!(segment, "crate" | "self" | "super")
}

fn item_vis(item: &Item) -> &Visibility {
    match item {
        Item::Const(i) => &i.vis,
        Item::Enum(i) => &i.vis,
        Item::Fn(i) => &i.vis,
        Item::Static(i) => &i.vis,
        Item::Struct(i) => &i.vis,
        Item::Trait(i) => &i.vis,
        Item::Type(i) => &i.vis,
        Item::Union(i) => &i.vis,
        Item::Use(i) => &i.vis,
        _ => &Visibility::Inherited,
    }
}

/// A unit or tuple struct is also a value: `Job`, `Job(1)`.
fn has_constructor(item: &Item) -> bool {
    matches!(item, Item::Struct(s) if !matches!(s.fields, Fields::Named(_)))
}

fn prelude(name: &str) -> Option<Res> {
    if let Some((_, path)) = STD_PRELUDE.iter().find(|(n, _)| *n == name) {
        return Some(Res::Std((*path).to_string()));
    }
    PRIMITIVES
        .contains(&name)
        .then(|| Res::Std(name.to_string()))
}

fn declared_type(item: &Item) -> Option<(String, DeclKind, &syn::Generics)> {
    let (ident, kind, generics) = match item {
        Item::Struct(i) => (&i.ident, DeclKind::Struct, &i.generics),
        Item::Enum(i) => (&i.ident, DeclKind::Enum, &i.generics),
        Item::Union(i) => (&i.ident, DeclKind::Union, &i.generics),
        Item::Trait(i) => (&i.ident, DeclKind::Trait, &i.generics),
        Item::Type(i) => (&i.ident, DeclKind::TypeAlias, &i.generics),
        _ => return None,
    };
    Some((ident.to_string(), kind, generics))
}

/// `type Order = crate::proto::Order;` declares no other `Order` than the one it
/// names, just like a `use`.
fn is_reexport(item: &Item) -> bool {
    let Item::Type(alias) = item else {
        return false;
    };
    let syn::Type::Path(target) = &*alias.ty else {
        return false;
    };
    let last = target.path.segments.last();
    last.is_some_and(|last| last.ident == alias.ident)
}

fn const_params(generics: &syn::Generics) -> Vec<usize> {
    generics
        .params
        .iter()
        .filter(|param| !matches!(param, syn::GenericParam::Lifetime(_)))
        .enumerate()
        .filter(|(_, param)| matches!(param, syn::GenericParam::Const(_)))
        .map(|(position, _)| position)
        .collect()
}

pub fn type_params(generics: &syn::Generics) -> Vec<String> {
    generics
        .params
        .iter()
        .filter_map(|param| match param {
            syn::GenericParam::Type(t) => Some(t.ident.to_string()),
            _ => None,
        })
        .collect()
}

/// The names a function body's block brings in with its items, which are
/// visible in the whole block, before and after the item.
pub fn block_items(block: &syn::Block) -> Vec<Import> {
    let mut out = Vec::new();
    for stmt in &block.stmts {
        let Stmt::Item(item) = stmt else { continue };
        if is_cfg_test(item_attrs(item)) {
            continue;
        }
        let (ident, ns) = match item {
            Item::Use(item_use) => {
                out.extend(imports_of(item_use));
                continue;
            }
            Item::Fn(i) => (&i.sig.ident, Some(Namespace::Value)),
            Item::Const(i) => (&i.ident, Some(Namespace::Value)),
            Item::Static(i) => (&i.ident, Some(Namespace::Value)),
            Item::Struct(i) if has_constructor(item) => (&i.ident, None),
            Item::Struct(i) => (&i.ident, Some(Namespace::Type)),
            Item::Enum(i) => (&i.ident, Some(Namespace::Type)),
            Item::Union(i) => (&i.ident, Some(Namespace::Type)),
            Item::Trait(i) => (&i.ident, Some(Namespace::Type)),
            Item::TraitAlias(i) => (&i.ident, Some(Namespace::Type)),
            Item::Type(i) => (&i.ident, Some(Namespace::Type)),
            Item::Mod(i) => (&i.ident, Some(Namespace::Type)),
            _ => continue,
        };
        out.push(Import::BlockItem {
            name: ident.to_string(),
            ns,
            cfg: has_cfg(item_attrs(item)),
        });
    }
    out
}

fn imports_of(item_use: &syn::ItemUse) -> Vec<Import> {
    let mut out = Vec::new();
    let written = Written {
        leading_colon: item_use.leading_colon.is_some(),
        cfg: has_cfg(&item_use.attrs),
    };
    flatten_use(&item_use.tree, Vec::new(), written, &mut out);
    out
}

/// What the names of one `use` item have in common.
#[derive(Clone, Copy)]
struct Written {
    leading_colon: bool,
    cfg: bool,
}

fn flatten_use(tree: &UseTree, prefix: Vec<String>, written: Written, out: &mut Vec<Import>) {
    let Written { leading_colon, cfg } = written;
    match tree {
        UseTree::Path(p) => {
            let mut next = prefix;
            next.push(p.ident.to_string());
            flatten_use(&p.tree, next, written, out);
        }
        UseTree::Name(n) => {
            let ident = n.ident.to_string();
            let (alias, path) = if ident == "self" {
                match prefix.last() {
                    Some(last) => (last.clone(), prefix),
                    None => return,
                }
            } else {
                let mut path = prefix;
                path.push(ident.clone());
                (ident, path)
            };
            out.push(Import::Named {
                alias,
                path,
                leading_colon,
                cfg,
            });
        }
        UseTree::Rename(r) => {
            let alias = r.rename.to_string();
            if alias == "_" {
                return;
            }
            let ident = r.ident.to_string();
            let path = if ident == "self" {
                prefix
            } else {
                let mut path = prefix;
                path.push(ident);
                path
            };
            out.push(Import::Named {
                alias,
                path,
                leading_colon,
                cfg,
            });
        }
        UseTree::Glob(_) => out.push(Import::Glob {
            path: prefix,
            leading_colon,
            cfg,
        }),
        UseTree::Group(g) => {
            for item in &g.items {
                flatten_use(item, prefix.clone(), written, out);
            }
        }
    }
}
