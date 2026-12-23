// Copyright 2022 Jeff Kim <hiking90@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Function bodies of target crates: who the sender is, what each
//! binding's type is, and the spawn and send edges that follow.
//!
//! The walk keeps a lexical type environment: one map per scope (block,
//! closure, `for`, `if let`, `while let`, match arm), innermost first on
//! lookup. A binding whose type cannot be decided is still recorded, as
//! `None`, so it shadows an outer binding of the same name instead of
//! letting the outer type leak in.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use proc_macro2::{Delimiter, TokenStream, TokenTree};
use quote::ToTokens;
use syn::parse::Parser;
use syn::punctuated::Punctuated;
use syn::visit::{self, Visit};
use syn::{
    Attribute, Expr, ExprCall, ExprClosure, ExprForLoop, ExprIf, ExprLet, ExprMatch,
    ExprMethodCall, ExprPath, ExprWhile, Fields, FnArg, GenericArgument, ImplItem, Item, ItemFn,
    ItemImpl, ItemMacro, ItemTrait, Local, Macro, Member, Pat, PathArguments, ReceiverKind,
    ReturnType, Signature, Stmt, Token, TraitItem, UnOp,
};

use crate::crate_tree::{compact_tokens, has_cfg, is_cfg_test, location_of, stmt_attrs, ModId};
use crate::discover::{
    actor_args, handler_sig, impl_role, is_unit, Builder, EdgeData, Endpoint, FnDecl, HandlerSig,
    ImplRole,
};
use crate::model::{Category, EdgeKind, Location, Resolution};
use crate::resolve::{
    block_items, last_segment, type_params, DeclId, DeclKind, Import, Namespace, Res, Resolved,
};
use crate::types::{agree, name_resolution, Compared, Ty, TyCtx};

/// Macros whose arguments are comma-separated expressions; their tokens are
/// re-parsed and walked like ordinary code. `format!`-style literals
/// parse as expressions too. Anything that fails to parse falls back to the
/// token scan.
const EXPR_MACROS: &[&str] = &[
    "anyhow",
    "assert",
    "assert_eq",
    "assert_ne",
    "bail",
    "dbg",
    "debug",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "ensure",
    "eprint",
    "eprintln",
    "error",
    "format",
    "format_args",
    "info",
    "join",
    "panic",
    "pin",
    "print",
    "println",
    "trace",
    "try_join",
    "vec",
    "warn",
    "write",
    "writeln",
];

/// Macros that never return, so a branch ending in one does not contribute
/// a type.
const DIVERGING_MACROS: &[&str] = &["bail", "panic", "todo", "unimplemented", "unreachable"];

fn macro_name(mac: &Macro) -> String {
    mac.path
        .segments
        .last()
        .map(|s| s.ident.to_string())
        .unwrap_or_default()
}

/// The name of an item macro: the one a `macro_rules!` declares, else the one
/// called.
fn item_macro_name(item: &ItemMacro) -> String {
    match &item.ident {
        Some(ident) => ident.to_string(),
        None => macro_name(&item.mac),
    }
}

/// The first comma-separated expression of a macro's tokens and the tokens
/// after it, for `matches!(expr, pattern)` whose second part is a pattern.
fn first_macro_expr(tokens: &TokenStream) -> Option<(Expr, TokenStream)> {
    let mut rest = tokens.clone().into_iter();
    let head: TokenStream = rest
        .by_ref()
        .take_while(|t| !matches!(t, TokenTree::Punct(p) if p.as_char() == ','))
        .collect();
    Some((syn::parse2(head).ok()?, rest.collect()))
}

fn diverges(expr: &Expr) -> bool {
    match strip(expr) {
        Expr::Return(_) | Expr::Break(_) | Expr::Continue(_) => true,
        Expr::Macro(m) => DIVERGING_MACROS.contains(&macro_name(&m.mac).as_str()),
        _ => false,
    }
}

/// rsactor's spawn functions (`src/lib.rs`).
const SPAWN_FNS: &[&str] = &["spawn", "spawn_with_mailbox_capacity", "spawn_with_options"];

/// `ActorRef` send methods and whether each one is an ask
/// (`src/actor_ref.rs`). Keep in sync with the public API.
const ACTOR_REF_SENDS: &[(&str, bool)] = &[
    ("tell", false),
    ("tell_with_timeout", false),
    ("tell_priority", false),
    ("blocking_tell", false),
    ("blocking_tell_priority", false),
    ("ask", true),
    ("ask_with_timeout", true),
    ("ask_priority", true),
    ("blocking_ask", true),
    ("blocking_ask_priority", true),
    ("ask_join", true),
];

/// Send methods of `TellHandler`/`AskHandler` (`src/handler.rs`), all of them
/// in [`ACTOR_REF_SENDS`] too.
const HANDLER_SENDS: &[&str] = &[
    "tell",
    "tell_with_timeout",
    "blocking_tell",
    "ask",
    "ask_with_timeout",
    "blocking_ask",
];

/// Iterator adapters whose closure receives the iterator's element.
const ADAPTERS: &[&str] = &[
    "for_each",
    "map",
    "filter",
    "filter_map",
    "find",
    "any",
    "all",
];

/// rsactor types and traits a UFCS send is written through.
const UFCS_ROOTS: &[&str] = &["ActorRef", "TellHandler", "AskHandler"];

fn send_kind(method: &str) -> Option<bool> {
    ACTOR_REF_SENDS
        .iter()
        .find(|(name, _)| *name == method)
        .map(|(_, ask)| *ask)
}

fn is_send(method: &str) -> bool {
    send_kind(method).is_some()
}

pub fn scan_bodies(b: &mut Builder) {
    let index = b.index;
    for (c, krate) in index.crates.iter().enumerate() {
        if !krate.is_target {
            continue;
        }
        let has_main = !krate.spec.target.starts_with("lib:");
        for (m, module) in krate.modules.iter().enumerate() {
            let module_path = krate.module_path(m).join("::");
            for item in &module.items {
                let place = Place {
                    krate: c,
                    module: m,
                    file: &module.file,
                };
                match item {
                    Item::Fn(f) => {
                        let path = format!("{module_path}::{}", f.sig.ident);
                        let sender = if has_main && m == 0 && f.sig.ident == "main" {
                            Endpoint::External
                        } else {
                            // Free functions group by module in DOT output.
                            fn_endpoint(b, c, &path, Some(&module_path))
                        };
                        let generics = type_params(&f.sig.generics);
                        let mut walker = Walker::new(b, place, sender, path, generics, None);
                        walker.walk_fn(&f.sig, &f.block);
                    }
                    Item::Impl(imp) => scan_impl(b, place, imp, &[]),
                    Item::Trait(t) => scan_trait(b, place, &module_path, t, &[]),
                    // `static ROUTER: LazyLock<..> = LazyLock::new(|| ..)`
                    Item::Static(s) => {
                        let path = format!("{module_path}::{}", s.ident);
                        let sender = fn_endpoint(b, c, &path, Some(&module_path));
                        Walker::new(b, place, sender, path, Vec::new(), None).walk_init(&s.expr);
                    }
                    Item::Const(i) => {
                        let path = format!("{module_path}::{}", i.ident);
                        let sender = fn_endpoint(b, c, &path, Some(&module_path));
                        let generics = type_params(&i.generics);
                        Walker::new(b, place, sender, path, generics, None).walk_init(&i.expr);
                    }
                    // `lazy_static! { .. }`: what it expands to is unknown, so
                    // only the token scan applies. The same goes for the body
                    // of a `macro_rules!`: it runs wherever the macro is used,
                    // and those places do not show the send.
                    Item::Macro(i) => {
                        let name = item_macro_name(i);
                        scan_macro(b, place, &module_path, &name, &i.mac, Vec::new(), &[]);
                    }
                    _ => {}
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Place<'f> {
    krate: usize,
    module: ModId,
    file: &'f Path,
}

fn fn_endpoint(b: &Builder, krate: usize, path: &str, owner: Option<&str>) -> Endpoint {
    Endpoint::Fn {
        target: b.index.crates[krate].spec.target.clone(),
        path: path.to_string(),
        owner: owner.map(str::to_string),
    }
}

/// Reports the calls in a macro written where an item stands, in the module,
/// type or trait `owner`. `blocks` as in [`scan_impl`].
fn scan_macro(
    b: &mut Builder,
    place: Place,
    owner: &str,
    name: &str,
    mac: &Macro,
    generics: Vec<String>,
    blocks: &[Vec<Import>],
) {
    let path = format!("{owner}::{name}!");
    let sender = fn_endpoint(b, place.krate, &path, Some(owner));
    let mut walker = Walker::new(b, place, sender, path, generics, None);
    walker.blocks = blocks.to_vec();
    walker.macro_candidates(name, mac.tokens.clone());
}

/// Sender rules for methods: an actor's `self` methods and its
/// `Actor`/`Message` trait methods send as the actor; any other function in
/// the impl is a function node. Treating `self`-less associated functions as
/// the actor would turn `Counter::incr(r)` called from `main` into a false
/// `Counter -> Counter` self-loop.
///
/// `blocks` holds the items of the enclosing function body's blocks, for an
/// impl written inside one.
fn scan_impl(b: &mut Builder, place: Place, imp: &ItemImpl, blocks: &[Vec<Import>]) {
    let index = b.index;
    let impl_generics = type_params(&imp.generics);
    let self_ty = TyCtx {
        index,
        krate: place.krate,
        module: place.module,
        generics: &impl_generics,
        self_ty: None,
        blocks,
    }
    .resolve(&imp.self_ty);
    // Not a guess: an edge has no mark for a sender that is one.
    let declared: Option<DeclId> = match &self_ty {
        Ty::Decl {
            id,
            inferred: false,
            ..
        } => Some(*id),
        _ => None,
    };
    let actor = declared.filter(|id| !b.actor_infos(*id).is_empty());
    let role = impl_role(index, place.krate, place.module, imp);
    let trait_methods_send_as_actor = matches!(role, Some(ImplRole::Actor | ImplRole::Message));
    let self_args = (role == Some(ImplRole::Actor)).then(|| {
        let cx = TyCtx {
            index,
            krate: place.krate,
            module: place.module,
            generics: &impl_generics,
            self_ty: Some(&self_ty),
            blocks,
        };
        let stated = actor_args(imp).map(|t| cx.resolve(&t.ty)).collect();
        agree(stated, index).unwrap_or_else(Ty::undetermined)
    });
    let type_path = match (&self_ty, declared) {
        (_, Some(id)) => index.decl_path(id),
        (Ty::Decl { .. }, None) => compact_tokens(&imp.self_ty.to_token_stream().to_string()),
        (other, None) => other.full_key(index),
    };
    for item in &imp.items {
        // `retry! { fn send(&self) { .. } }`
        if let ImplItem::Macro(i) = item {
            if !is_cfg_test(&i.attrs) {
                let name = macro_name(&i.mac);
                let generics = impl_generics.clone();
                scan_macro(b, place, &type_path, &name, &i.mac, generics, blocks);
            }
        }
        if let ImplItem::Const(i) = item {
            if is_cfg_test(&i.attrs) {
                continue;
            }
            let path = format!("{type_path}::{}", i.ident);
            let sender = fn_endpoint(b, place.krate, &path, Some(&type_path));
            let mut generics = impl_generics.clone();
            generics.extend(type_params(&i.generics));
            let mut walker = Walker::new(b, place, sender, path, generics, Some(self_ty.clone()));
            walker.blocks = blocks.to_vec();
            walker.walk_init(&i.expr);
        }
        let ImplItem::Fn(f) = item else { continue };
        if is_cfg_test(&f.attrs) {
            continue;
        }
        let path = format!("{type_path}::{}", f.sig.ident);
        let sender = match actor {
            Some(id) if f.sig.receiver().is_some() || trait_methods_send_as_actor => {
                Endpoint::Actor(id)
            }
            _ => fn_endpoint(b, place.krate, &path, Some(&type_path)),
        };
        let mut generics = impl_generics.clone();
        generics.extend(type_params(&f.sig.generics));
        let mut walker = Walker::new(b, place, sender, path, generics, Some(self_ty.clone()));
        walker.self_args = self_args.clone();
        walker.blocks = blocks.to_vec();
        walker.walk_fn(&f.sig, &f.block);
    }
}

/// Trait default method bodies and `const` defaults send as the trait's item.
/// `blocks` as in [`scan_impl`].
fn scan_trait(
    b: &mut Builder,
    place: Place,
    module_path: &str,
    t: &ItemTrait,
    blocks: &[Vec<Import>],
) {
    let owner = format!("{module_path}::{}", t.ident);
    for item in &t.items {
        if let TraitItem::Macro(i) = item {
            if !is_cfg_test(&i.attrs) {
                let name = macro_name(&i.mac);
                let generics = type_params(&t.generics);
                scan_macro(b, place, &owner, &name, &i.mac, generics, blocks);
            }
        }
        if let TraitItem::Const(i) = item {
            if let (Some((_, init)), false) = (&i.default, is_cfg_test(&i.attrs)) {
                let path = format!("{owner}::{}", i.ident);
                let sender = fn_endpoint(b, place.krate, &path, Some(&owner));
                let mut generics = type_params(&t.generics);
                generics.push("Self".to_string());
                let mut walker = Walker::new(b, place, sender, path, generics, None);
                walker.blocks = blocks.to_vec();
                walker.walk_init(init);
            }
        }
        let TraitItem::Fn(f) = item else { continue };
        if is_cfg_test(&f.attrs) {
            continue;
        }
        let Some(block) = &f.default else { continue };
        let path = format!("{owner}::{}", f.sig.ident);
        let sender = fn_endpoint(b, place.krate, &path, Some(&owner));
        let mut generics = type_params(&t.generics);
        generics.extend(type_params(&f.sig.generics));
        generics.push("Self".to_string());
        let mut walker = Walker::new(b, place, sender, path, generics, None);
        walker.blocks = blocks.to_vec();
        walker.walk_fn(&f.sig, block);
    }
}

/// How a send's receiver was classified.
enum Receiver {
    Actor {
        to: Endpoint,
        resolution: Resolution,
    },
    Handlers(HandlerSig),
    /// Known not to be rsactor: drop the call.
    Unrelated,
    /// A type the rules do not follow; report it.
    Unsupported(String),
    /// Type not determined.
    Unknown,
}

type Scope = HashMap<String, Option<Ty>>;

/// Fields by name; those of a tuple struct are named by their position.
type FieldList = Vec<(String, Ty)>;

struct Walker<'w, 'i, 'a, 'f> {
    b: &'w mut Builder<'i, 'a>,
    place: Place<'f>,
    sender: Endpoint,
    /// Path of the function being walked, the prefix for nested `fn` items.
    fn_path: String,
    generics: Vec<String>,
    self_ty: Option<Ty>,
    /// `Self::Args` inside an `impl Actor`.
    self_args: Option<Ty>,
    scopes: Vec<Scope>,
    /// Element type for the parameter of the closure passed to an iterator
    /// adapter. Set right before that closure is visited.
    closure_hint: Option<Ty>,
    /// `use` declarations and items of the enclosing blocks, innermost last.
    blocks: Vec<Vec<Import>>,
}

impl<'w, 'i, 'a, 'f> Walker<'w, 'i, 'a, 'f> {
    fn new(
        b: &'w mut Builder<'i, 'a>,
        place: Place<'f>,
        sender: Endpoint,
        fn_path: String,
        generics: Vec<String>,
        self_ty: Option<Ty>,
    ) -> Self {
        Walker {
            b,
            place,
            sender,
            fn_path,
            generics,
            self_ty,
            self_args: None,
            scopes: Vec::new(),
            closure_hint: None,
            blocks: Vec::new(),
        }
    }

    fn resolve_path(&self, path: &syn::Path, ns: Namespace) -> Option<Resolved> {
        self.resolve_segments(&segments_of(path), path.leading_colon.is_some(), ns)
    }

    /// Resolves a path written in an expression or pattern. `Self`, the
    /// generic parameters and type aliases, which [`TyCtx`] handles where a
    /// type is written, are handled here; the result is never an alias whose
    /// target is known.
    fn resolve_segments(
        &self,
        segments: &[String],
        leading_colon: bool,
        ns: Namespace,
    ) -> Option<Resolved> {
        let index = self.b.index;
        let (first, rest) = segments.split_first()?;
        if !leading_colon {
            if first == "Self" {
                let Some(Ty::Decl { id, inferred, .. }) = &self.self_ty else {
                    return None;
                };
                let res = match rest {
                    [] => Res::Decl(*id),
                    [name] if index.has_variant(*id, name) => Res::Variant(*id, name.clone()),
                    _ => return None,
                };
                return Some(Resolved {
                    res,
                    inferred: *inferred,
                });
            }
            if self.generics.contains(first) {
                return None;
            }
        }
        let resolved = index.resolve_segments_scoped(
            self.place.krate,
            self.place.module,
            segments,
            leading_colon,
            ns,
            &self.blocks,
        )?;
        match resolved.res {
            Res::Decl(id) if index.decls[id].kind == DeclKind::TypeAlias => {
                let Place { krate, module, .. } = self.place;
                let target = index.alias_target(id, krate, module);
                let target = target.map(|target| Resolved {
                    inferred: target.inferred || resolved.inferred,
                    ..target
                });
                Some(target.unwrap_or(resolved))
            }
            _ => Some(resolved),
        }
    }

    /// The declared type in front of an associated function call
    /// (`Type::f(..)`, `Self::f(..)`), if the prefix names one; several if they
    /// are `cfg` alternatives. A function of a trait is one of a type not
    /// named there.
    fn assoc_owners(&self, path: &syn::Path) -> Option<Vec<Ty>> {
        let segments = segments_of(path);
        let (_, prefix) = segments.split_last()?;
        if prefix == ["Self"] {
            return match &self.self_ty {
                Some(t @ Ty::Decl { .. }) => Some(vec![t.clone()]),
                _ => None,
            };
        }
        let resolved =
            self.resolve_segments(prefix, path.leading_colon.is_some(), Namespace::Type)?;
        let owner = |res: &Res| match res {
            Res::Decl(id)
                if matches!(
                    self.b.index.decls[*id].kind,
                    DeclKind::Struct | DeclKind::Enum | DeclKind::Union
                ) =>
            {
                Some(Ty::Decl {
                    id: *id,
                    args: Vec::new(),
                    inferred: resolved.inferred,
                })
            }
            _ => None,
        };
        resolved.res.candidates().iter().map(owner).collect()
    }

    /// The declarations that exist where this code is: `cfg` alternatives of
    /// the module it is in do not.
    fn seen<'d>(&self, decls: &'d [FnDecl<'a>]) -> Vec<&'d FnDecl<'a>> {
        let Place { krate, module, .. } = self.place;
        let apart = |f: &FnDecl| f.krate == krate && self.b.index.apart(krate, f.module, module);
        let near: Vec<&FnDecl> = decls.iter().filter(|f| !apart(f)).collect();
        if near.is_empty() {
            decls.iter().collect()
        } else {
            near
        }
    }

    /// Return type stated by a declared signature. `receiver` is what
    /// `Self` stands for; the impl's generic parameters are replaced by the
    /// receiver's arguments. Any other generic parameter in the return type
    /// belongs to the callee and cannot be known without inference; left in
    /// place, it would read as a type of the caller.
    fn fn_return(&self, f: &FnDecl, receiver: Option<&Ty>) -> Option<Ty> {
        let ReturnType::Type(_, ty) = &f.sig.output else {
            return Some(Ty::Tuple(Vec::new()));
        };
        let mut generics = f.impl_generics.clone();
        generics.extend(type_params(&f.sig.generics));
        // `Self` is replaced together with the parameters: the receiver's
        // type is written in the caller's terms, so it must not go through
        // the replacement of the callee's.
        generics.push("Self".to_string());
        let mut params: Vec<String> = Vec::new();
        let mut args: Vec<Ty> = Vec::new();
        if let Some(self_ty) = receiver.map(Ty::auto_deref) {
            params.push("Self".to_string());
            args.push(self_ty.clone());
            if let Ty::Decl { args: given, .. } = self_ty {
                for (param, arg) in f.impl_self_args.iter().zip(given) {
                    if let Ty::Generic(name) = param {
                        params.push(name.clone());
                        args.push(arg.clone());
                    }
                }
            }
        }
        let out = TyCtx {
            index: self.b.index,
            krate: f.krate,
            module: f.module,
            generics: &generics,
            self_ty: None,
            blocks: &[],
        }
        .resolve(ty)
        .instantiate(&params, &args);
        match out {
            Ty::Unknown { .. } | Ty::ImplTrait(_) => None,
            out if f.sig.asyncness.is_some() => Some(Ty::Future(Box::new(out))),
            out => Some(out),
        }
    }

    /// A method or associated function declared on a type in scope.
    fn declared_method(&self, owner: &Ty, name: &str) -> Option<Ty> {
        let Ty::Decl { id, inferred, .. } = owner.auto_deref() else {
            return None;
        };
        let decls = self.b.methods.get(&(*id, name.to_string()))?;
        let types = self
            .seen(decls)
            .into_iter()
            .map(|f| self.fn_return(f, Some(owner)))
            .collect::<Option<Vec<Ty>>>()?;
        Some(marked(agree(types, self.b.index)?, *inferred))
    }

    fn walk_fn(&mut self, sig: &Signature, block: &syn::Block) {
        self.scopes.push(Scope::new());
        for input in &sig.inputs {
            match input {
                FnArg::Typed(param) => {
                    let ty = self.param_ty(&param.ty);
                    self.bind_under(&param.attrs, &param.pat, Some(ty));
                }
                // `self: Arc<Self>`, unless method calls do not see through
                // the type: `Pin<&mut Self>`.
                FnArg::Receiver(receiver) => {
                    let ReceiverKind::Typed(_, ty) = &receiver.kind else {
                        continue;
                    };
                    let ty = self.resolve_ty(ty);
                    if self.self_ty.as_ref() == Some(ty.auto_deref()) {
                        self.bind("self".to_string(), Some(ty));
                    }
                }
            }
        }
        self.visit_block(block);
        self.scopes.pop();
    }

    /// The initializer of a `static` or `const`.
    fn walk_init(&mut self, expr: &Expr) {
        self.scopes.push(Scope::new());
        self.visit_expr(expr);
        self.scopes.pop();
    }

    // ----- types ---------------------------------------------------------

    fn ctx(&self) -> TyCtx<'_, 'a> {
        TyCtx {
            index: self.b.index,
            krate: self.place.krate,
            module: self.place.module,
            generics: &self.generics,
            self_ty: self.self_ty.as_ref(),
            blocks: &self.blocks,
        }
    }

    fn resolve_ty(&self, ty: &syn::Type) -> Ty {
        self.ctx().resolve(ty)
    }

    /// A parameter or annotation type. In an `impl Actor`, `Self::Args` is the
    /// `type Args` stated there; everything else resolves normally.
    fn param_ty(&self, ty: &syn::Type) -> Ty {
        if let (syn::Type::Path(tp), Some(args)) = (ty, &self.self_args) {
            if segments_of(&tp.path) == ["Self", "Args"] {
                return args.clone();
            }
        }
        self.resolve_ty(ty)
    }

    fn lookup(&self, name: &str) -> Option<Option<Ty>> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name).cloned())
    }

    fn bind(&mut self, name: String, ty: Option<Ty>) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name, ty);
        }
    }

    /// Binds the names of a pattern whose binding has the attributes `attrs`.
    /// Under a `cfg` it need not be there, so a name it would shadow, the one
    /// of the other alternative included, has to have the same type.
    fn bind_under(&mut self, attrs: &[Attribute], pat: &Pat, ty: Option<Ty>) {
        if !has_cfg(attrs) {
            self.bind_pat(pat, ty);
            return;
        }
        self.scopes.push(Scope::new());
        self.bind_pat(pat, ty);
        for (name, ty) in self.scopes.pop().unwrap_or_default() {
            let ty = match self.lookup(&name) {
                Some(shadowed) => ty
                    .zip(shadowed)
                    .and_then(|(a, b)| agree(vec![a, b], self.b.index)),
                None => ty,
            };
            self.bind(name, ty);
        }
    }

    /// Whether a name in a pattern is a unit variant or unit struct, which
    /// the pattern compares with, and not a new binding.
    fn is_constant(&self, name: &str) -> bool {
        self.resolve_segments(&[name.to_string()], false, Namespace::Value)
            .is_some_and(|resolved| {
                let mut all = resolved.res.candidates().iter();
                !resolved.inferred && all.all(|r| matches!(r, Res::Variant(..) | Res::Decl(_)))
            })
    }

    /// Binds every name in a pattern, taking element types from `ty` where
    /// the pattern's shape allows it; names that get no type are bound to
    /// `None` so they still shadow.
    fn bind_pat(&mut self, pat: &Pat, ty: Option<Ty>) {
        match pat {
            Pat::Ident(p)
                if p.by_ref.is_none()
                    && p.mutability.is_none()
                    && p.subpat.is_none()
                    && (p.ident == "None" || self.is_constant(&p.ident.to_string())) => {}
            Pat::Ident(p) => {
                self.bind(p.ident.to_string(), ty.clone());
                if let Some((_, sub)) = &p.subpat {
                    self.bind_pat(sub, ty);
                }
            }
            Pat::Type(p) => {
                let annotated = self.param_ty(&p.ty);
                self.bind_pat(&p.pat, Some(annotated));
            }
            Pat::Tuple(p) => {
                let items = ty.and_then(|t| match t.auto_deref() {
                    Ty::Tuple(items) => Some(items.clone()),
                    _ => None,
                });
                let elems: Vec<&Pat> = p.elems.iter().collect();
                self.bind_positional(&elems, items.as_deref());
            }
            Pat::TupleStruct(p) => {
                let fields = ty.and_then(|t| self.tuple_struct_fields(&p.path, &t));
                let elems: Vec<&Pat> = p.elems.iter().collect();
                self.bind_positional(&elems, fields.as_deref());
            }
            Pat::Struct(p) => {
                let fields = ty.and_then(|t| self.named_fields(&p.path, Namespace::Type, &t));
                for field in &p.fields {
                    let fields = fields.as_ref();
                    let field_ty = fields.and_then(|fields| field_named(fields, &field.member));
                    self.bind_pat(&field.pat, field_ty);
                }
            }
            Pat::Reference(p) => self.bind_pat(&p.pat, ty.map(unreferenced)),
            Pat::Paren(p) => self.bind_pat(&p.pat, ty),
            Pat::Guard(p) => self.bind_pat(&p.pat, ty),
            Pat::Or(p) => {
                for case in &p.cases {
                    self.bind_pat(case, ty.clone());
                }
            }
            Pat::Slice(p) => {
                let elem = ty.and_then(|t| elem_of(&t));
                for e in &p.elems {
                    // `rest @ ..` is a slice of what the others leave.
                    let rest = matches!(e, Pat::Ident(p)
                        if matches!(&p.subpat, Some((_, sub)) if matches!(**sub, Pat::Rest(_))));
                    let ty = match elem.clone() {
                        Some(elem) if rest => Some(Ty::Slice(Box::new(elem))),
                        elem => elem,
                    };
                    self.bind_pat(e, ty);
                }
            }
            _ => {}
        }
    }

    /// Tuple-like patterns, honouring a `..` rest: elements before it map
    /// from the front, elements after it from the back.
    fn bind_positional(&mut self, elems: &[&Pat], items: Option<&[Ty]>) {
        let rest = elems.iter().position(|p| matches!(p, Pat::Rest(_)));
        for (i, elem) in elems.iter().enumerate() {
            let ty = items.and_then(|items| match rest {
                Some(r) if i > r => {
                    let from_end = elems.len() - i;
                    items.len().checked_sub(from_end).and_then(|j| items.get(j))
                }
                _ => items.get(i),
            });
            self.bind_pat(elem, ty.cloned());
        }
    }

    /// Field types of `Some(..)`, `Ok(..)`, `Err(..)`, a tuple struct or a
    /// tuple variant, instantiated with the scrutinee's generic arguments.
    fn tuple_struct_fields(&self, path: &syn::Path, ty: &Ty) -> Option<Vec<Ty>> {
        let last = path.segments.last()?.ident.to_string();
        let (std_name, args) = std_parts(ty.auto_deref()).unwrap_or(("", &[]));
        match (last.as_str(), std_name) {
            ("Some", "Option") | ("Ok", "Result") => return args.first().map(|t| vec![t.clone()]),
            ("Err", "Result") => return args.get(1).map(|t| vec![t.clone()]),
            _ => {}
        }
        let fields = self.named_fields(path, Namespace::Value, ty)?;
        Some(fields.into_iter().map(|(_, t)| t).collect())
    }

    /// Fields of the struct or enum variant a pattern path names.
    fn named_fields(&self, path: &syn::Path, ns: Namespace, ty: &Ty) -> Option<FieldList> {
        let resolved = self.resolve_path(path, ns)?;
        let args = match ty.auto_deref() {
            Ty::Decl { args, .. } => args.clone(),
            _ => Vec::new(),
        };
        let fields = match resolved.res {
            Res::Decl(id) => self.decl_fields(id, &args, None),
            Res::Variant(id, variant) => self.decl_fields(id, &args, Some(&variant)),
            _ => None,
        }?;
        let mark = |(name, ty)| (name, marked(ty, resolved.inferred));
        Some(fields.into_iter().map(mark).collect())
    }

    /// Fields of a declared struct (or one enum variant), with the
    /// declaration's generic parameters replaced by `args`. One whose type
    /// differs between `cfg` alternatives is undetermined.
    fn decl_fields(&self, id: DeclId, args: &[Ty], variant: Option<&str>) -> Option<FieldList> {
        let lists = self.field_lists(id, args, |name| name == variant);
        let same_length = lists.iter().all(|list| list.len() == lists[0].len());
        let mut merged: Vec<(String, Vec<Ty>)> = Vec::new();
        let some = !lists.is_empty();
        for (name, ty) in lists.into_iter().flatten() {
            match merged.iter_mut().find(|(n, _)| *n == name) {
                Some((_, types)) => types.push(ty),
                None => merged.push((name, vec![ty])),
            }
        }
        // Positions say nothing if the alternatives have a different number.
        let positional = merged.iter().any(|(name, _)| is_position(name));
        let fields = merged.into_iter().map(|(name, types)| {
            let ty = agree(types, self.b.index).filter(|_| same_length || !positional);
            (name, ty.unwrap_or_else(Ty::undetermined))
        });
        some.then(|| fields.collect())
    }

    /// The fields of every `cfg` alternative of a declaration: of a struct if
    /// `wanted(None)`, of an enum variant if `wanted` takes its name.
    fn field_lists(
        &self,
        id: DeclId,
        args: &[Ty],
        wanted: impl Fn(Option<&str>) -> bool,
    ) -> Vec<FieldList> {
        let index = self.b.index;
        let mut lists = Vec::new();
        for id in index.seen_from(id, self.place.krate, self.place.module) {
            let all: Vec<&Fields> = match index.decl_item(id) {
                Item::Struct(s) if wanted(None) => vec![&s.fields],
                Item::Enum(e) => e
                    .variants
                    .iter()
                    .filter(|v| !is_cfg_test(&v.attrs) && wanted(Some(&v.ident.to_string())))
                    .map(|v| &v.fields)
                    .collect(),
                _ => continue,
            };
            let decl = &index.decls[id];
            let self_ty = Ty::Decl {
                id,
                args: args.to_vec(),
                inferred: false,
            };
            let cx = TyCtx {
                index,
                krate: decl.krate,
                module: decl.module,
                generics: &decl.generics,
                self_ty: Some(&self_ty),
                blocks: &[],
            };
            // Inside the declaration's own impl its parameters are in scope.
            let own = args.len() == decl.generics.len()
                && args
                    .iter()
                    .zip(&decl.generics)
                    .all(|(arg, param)| matches!(arg, Ty::Generic(name) if name == param));
            for fields in all {
                let fields: Vec<&syn::Field> =
                    fields.iter().filter(|f| !is_cfg_test(&f.attrs)).collect();
                // A field that need not be there shifts the ones after it.
                let shifted = fields
                    .iter()
                    .any(|f| f.ident.is_none() && has_cfg(&f.attrs));
                let list = fields.iter().enumerate().map(|(i, f)| {
                    let name = f
                        .ident
                        .as_ref()
                        .map_or_else(|| i.to_string(), |ident| ident.to_string());
                    let ty = cx.resolve(&f.ty);
                    let ty = match shifted {
                        true => Ty::undetermined(),
                        false if own => ty,
                        false => ty.instantiate(&decl.generics, args),
                    };
                    (name, ty)
                });
                lists.push(list.collect());
            }
        }
        lists
    }

    fn field_ty(&self, base: &Ty, member: &Member) -> Option<Ty> {
        match (base.auto_deref(), member) {
            (Ty::Tuple(items), Member::Unnamed(i)) => items.get(i.index as usize).cloned(),
            (Ty::Decl { id, args, inferred }, _) => {
                let fields = self.decl_fields(*id, args, None)?;
                Some(marked(field_named(&fields, member)?, *inferred))
            }
            _ => None,
        }
    }

    /// The type of an expression, as far as the binding rules and the
    /// built-in return type table go.
    fn type_of(&self, expr: &Expr) -> Option<Ty> {
        match strip(expr) {
            Expr::Path(p) if p.qself.is_none() => {
                if p.path.segments.len() == 1 {
                    let name = p.path.segments[0].ident.to_string();
                    if name == "self" {
                        let bound = self.lookup(&name);
                        return bound.unwrap_or_else(|| self.self_ty.clone());
                    }
                    if let Some(binding) = self.lookup(&name) {
                        return binding;
                    }
                }
                // A unit struct or unit variant used as a value:
                // `let job = Job;`, `let c = Command::Start;`.
                self.path_type(&p.path, Namespace::Value)
            }
            Expr::Field(f) => {
                let base = self.type_of(&f.base)?;
                self.field_ty(&base, &f.member)
            }
            Expr::MethodCall(mc) => {
                let receiver = self.type_of(&mc.receiver)?;
                let method = mc.method.to_string();
                // `v.get(1..)` is a part of `v`, not one of its items.
                let part = matches!(method.as_str(), "get" | "get_mut")
                    && matches!(mc.args.first().map(strip), Some(Expr::Range(_)));
                if let (true, Some(elem)) = (part, elem_of(&receiver)) {
                    let slice = Ty::Slice(Box::new(elem));
                    return Some(option(Ty::Ref(Box::new(slice))));
                }
                method_return(&receiver, &method)
                    .or_else(|| self.declared_method(&receiver, &method))
            }
            Expr::Call(call) => self.call_return(call),
            // What any other future yields is not in its type as far as `Ty`
            // shows it: `Pin<Box<dyn Future<Output = T>>>`.
            Expr::Await(a) => match self.type_of(&a.base)? {
                Ty::Future(output) => Some(*output),
                Ty::Rsactor { name, args } if name == "BoxFuture" => args.into_iter().next(),
                _ => None,
            },
            Expr::Tuple(t) => Some(Ty::Tuple(
                t.elems
                    .iter()
                    .map(|e| self.type_of(e).unwrap_or_else(Ty::undetermined))
                    .collect(),
            )),
            Expr::Reference(r) => self.type_of(&r.expr),
            Expr::Unary(u) if matches!(u.op, UnOp::Deref(_)) => match self.type_of(&u.expr)? {
                Ty::Ref(inner) => Some(*inner),
                // `Deref` gives a type that is not looked up. `*self` only
                // undoes the `&` of `&self`.
                Ty::Decl { id, .. } if self.b.deref_impls.contains(&id) && !is_self(&u.expr) => {
                    None
                }
                other => Some(guarded(&other).unwrap_or(other.auto_deref()).clone()),
            },
            Expr::Try(t) => {
                let inner = self.type_of(&t.expr)?;
                match std_parts(inner.auto_deref()) {
                    Some(("Option" | "Result", args)) => args.first().cloned(),
                    _ => None,
                }
            }
            Expr::Index(i) => {
                let base = self.type_of(&i.expr)?;
                if matches!(strip(&i.index), Expr::Range(_)) {
                    return elem_of(&base).map(|t| Ty::Slice(Box::new(t)));
                }
                match std_parts(base.auto_deref()) {
                    Some(("HashMap" | "BTreeMap", args)) => args.get(1).cloned(),
                    _ => elem_of(&base),
                }
            }
            Expr::Struct(s) => self.path_type(&s.path, Namespace::Type),
            Expr::Cast(c) => Some(self.resolve_ty(&c.ty)),
            _ => None,
        }
    }

    /// `f(..)` where `f` is a parameter or a `let`, such as a closure: no item
    /// of that name is called.
    fn is_binding(&self, segments: &[String], leading_colon: bool) -> bool {
        match segments {
            [name] if !leading_colon => self.lookup(name).is_some(),
            _ => false,
        }
    }

    /// Calls whose result type is known: rsactor spawns,
    /// `ActorRef::downgrade(&r)`, `Arc::clone(&r)`, tuple-struct and
    /// tuple-variant constructors, and functions whose signature states the
    /// type.
    fn call_return(&self, call: &ExprCall) -> Option<Ty> {
        // `<Job as FromEvent>::from_event(e)`: the path alone names neither.
        let func = match &*call.func {
            Expr::Path(func) if func.qself.is_none() => func,
            _ => return None,
        };
        let segments = segments_of(&func.path);
        if self.is_binding(&segments, func.path.leading_colon.is_some()) {
            return None;
        }
        let resolved = self
            .resolve_path(&func.path, Namespace::Value)
            .map(|r| r.res);
        let last = segments.last()?;
        let all = resolved.as_ref().map_or(&[][..], Res::candidates);
        if matches!(all, [Res::Value(..), ..]) {
            let mut types = Vec::new();
            for res in all {
                let Res::Value(krate, module, name) = res else {
                    return None;
                };
                let decls = self.b.functions.get(&(*krate, *module, name.clone()))?;
                for f in self.seen(decls) {
                    types.push(self.fn_return(f, None)?);
                }
            }
            return agree(types, self.b.index);
        }
        let is_assoc = all.iter().all(|res| match res {
            Res::Variant(id, name) => !self.b.index.has_variant(*id, name),
            Res::Unseen { .. } => true,
            _ => false,
        });
        if is_assoc {
            let owners = self.assoc_owners(&func.path)?;
            let types = owners.iter().map(|owner| self.declared_method(owner, last));
            return agree(types.collect::<Option<Vec<Ty>>>()?, self.b.index);
        }
        match resolved {
            Some(Res::Rsactor(name)) if SPAWN_FNS.contains(&name.as_str()) => {
                let target = self.spawn_target(func, call.args.first(), None)?;
                Some(Ty::Tuple(vec![
                    Ty::Rsactor {
                        name: "ActorRef".to_string(),
                        args: vec![target],
                    },
                    Ty::Unknown {
                        text: "JoinHandle".to_string(),
                        args: Vec::new(),
                        named: true,
                    },
                ]))
            }
            Some(Res::Rsactor(name))
                if name == "downgrade"
                    && segments.len() >= 2
                    && segments[segments.len() - 2] == "ActorRef" =>
            {
                let arg = self.type_of(call.args.first()?)?;
                method_return(&arg, "downgrade")
            }
            Some(Res::Rsactor(_) | Res::Std(_))
                if last == "clone" && segments.len() >= 2 && call.args.len() == 1 =>
            {
                // `Arc::clone(x)` is an `Arc`, however many `&` are in front.
                let arg = self.type_of(call.args.first()?)?;
                Some(cloned(&arg, "clone"))
            }
            _ => self.path_type(&func.path, Namespace::Value),
        }
    }

    /// The type a struct or variant path names: a struct, or the enum of a
    /// variant.
    fn path_type(&self, path: &syn::Path, ns: Namespace) -> Option<Ty> {
        let resolved = self.resolve_path(path, ns)?;
        let id = match resolved.res {
            Res::Decl(id) if self.b.index.decls[id].kind == DeclKind::Struct => id,
            Res::Variant(id, name) if self.b.index.has_variant(id, &name) => id,
            _ => return None,
        };
        Some(Ty::Decl {
            id,
            args: Vec::new(),
            inferred: resolved.inferred,
        })
    }

    /// The message type of a send argument.
    fn message_of(&self, expr: &Expr) -> Option<(Ty, Resolution)> {
        if let Some(ty) = self.type_of(expr) {
            let resolution = ty.resolution();
            return Some((ty, resolution));
        }
        let Expr::Call(call) = strip(expr) else {
            return None;
        };
        let func = match &*call.func {
            Expr::Path(func) if func.qself.is_none() => func,
            _ => return None,
        };
        // `M::new(..)` with no visible signature: assume `Self` only for a
        // type declared in the declaration scope; `Box::new(..)` would
        // otherwise give `Box`.
        let owners = self.assoc_owners(&func.path)?;
        let [owner @ Ty::Decl { id, .. }] = owners.as_slice() else {
            return None;
        };
        let last = func.path.segments.last()?.ident.to_string();
        // The signature is visible and does not state the type.
        if self.b.methods.contains_key(&(*id, last)) {
            return None;
        }
        let resolution = owner.resolution().weakest(Resolution::Assumed);
        Some((owner.clone(), resolution))
    }

    // ----- branch expressions ----------------------------------------

    /// The type of a `match`, `if`/`else` or block expression used as a
    /// value: every branch that does not diverge must agree. `None` means
    /// the expression diverges; `Some(None)` means the type is unknown.
    /// Branch bindings live in temporary scopes, so nothing leaks out.
    fn branch_type(&mut self, expr: &Expr) -> Option<Option<Ty>> {
        if diverges(expr) {
            return None;
        }
        match strip(expr) {
            Expr::Block(b) => self.block_type(&b.block),
            Expr::Unsafe(u) => self.block_type(&u.block),
            Expr::If(expr_if) => {
                let Some((_, else_branch)) = &expr_if.else_branch else {
                    return Some(None);
                };
                self.scopes.push(Scope::new());
                self.bind_condition(&expr_if.cond);
                let then = self.block_type(&expr_if.then_branch);
                self.scopes.pop();
                let other = self.branch_type(else_branch);
                self.merge(vec![then, other])
            }
            Expr::Match(expr_match) => {
                let scrutinee = self.type_of(&expr_match.expr);
                let mut arms = Vec::new();
                for arm in &expr_match.arms {
                    if is_cfg_test(&arm.attrs) {
                        continue;
                    }
                    self.scopes.push(Scope::new());
                    let pat = match &arm.pat {
                        Pat::Guard(g) => &*g.pat,
                        other => other,
                    };
                    self.bind_pat(pat, scrutinee.clone());
                    arms.push(self.branch_type(&arm.body));
                    self.scopes.pop();
                }
                self.merge(arms)
            }
            other => Some(self.type_of(other)),
        }
    }

    fn block_type(&mut self, block: &syn::Block) -> Option<Option<Ty>> {
        self.blocks.push(block_items(block));
        self.scopes.push(Scope::new());
        let stmts: Vec<&Stmt> = block
            .stmts
            .iter()
            .filter(|stmt| !is_cfg_test(stmt_attrs(stmt)))
            .collect();
        let tail = first_tail(&stmts);
        let mut result = Some(None);
        let mut tails = Vec::new();
        for (i, stmt) in stmts.into_iter().enumerate() {
            // What is under a `cfg` need not be there to end the block.
            let ends = !has_cfg(stmt_attrs(stmt));
            match stmt {
                Stmt::Local(local) => {
                    let ty = local
                        .init
                        .as_ref()
                        .and_then(|init| self.type_of(&init.expr));
                    self.bind_under(&local.attrs, &local.pat, ty);
                }
                Stmt::Expr(e, None) if i >= tail => tails.push(self.branch_type(e)),
                Stmt::Expr(e, Some(_)) if ends && diverges(e) => {
                    result = None;
                    break;
                }
                Stmt::Macro(m)
                    if ends && DIVERGING_MACROS.contains(&macro_name(&m.mac).as_str()) =>
                {
                    result = None;
                    break;
                }
                _ => {}
            }
        }
        self.scopes.pop();
        self.blocks.pop();
        if tails.is_empty() {
            return result;
        }
        let live: Vec<Option<Ty>> = tails.into_iter().flatten().collect();
        if live.is_empty() {
            return None;
        }
        let types: Option<Vec<Ty>> = live.into_iter().collect();
        Some(types.and_then(|types| agree(types, self.b.index)))
    }

    /// Binds the names of `if let` conditions, including `&&` chains.
    fn bind_condition(&mut self, cond: &Expr) {
        match strip(cond) {
            Expr::Let(expr_let) => {
                let ty = self.type_of(&expr_let.expr);
                self.bind_pat(&expr_let.pat, ty);
            }
            Expr::Binary(binary) if matches!(binary.op, syn::BinOp::And(_)) => {
                self.bind_condition(&binary.left);
                self.bind_condition(&binary.right);
            }
            _ => {}
        }
    }

    fn merge(&self, branches: Vec<Option<Option<Ty>>>) -> Option<Option<Ty>> {
        let live: Vec<Option<Ty>> = branches.into_iter().flatten().collect();
        if live.is_empty() {
            return None;
        }
        let types: Option<Vec<Ty>> = live.into_iter().collect();
        Some(types.and_then(|t| self.one_of(t)))
    }

    /// The type of a value that comes from one of several branches. They are
    /// all of one type, but an expression does not always show its arguments
    /// (`Handle { .. }`, `make::<Router>()`), so the one that shows most of
    /// them is taken unless two are known to differ. A `&` does not count: the
    /// type of `&x` is given as that of `x`.
    fn one_of(&self, types: Vec<Ty>) -> Option<Ty> {
        let index = self.b.index;
        let bare: Vec<Ty> = types.iter().cloned().map(unreferenced).collect();
        let same = bare.iter().enumerate().all(|(i, a)| {
            let mut later = bare[i + 1..].iter();
            later.all(|b| a.compare(b, index) != Compared::Different)
        });
        let shown = |ty: &Ty| (ty.full_key(index).len(), ty.resolution());
        types.into_iter().max_by_key(shown).filter(|_| same)
    }

    // ----- receivers -----------------------------------------------------

    fn classify(&self, ty: Option<&Ty>, method: &str) -> Receiver {
        let Some(ty) = ty else {
            return Receiver::Unknown;
        };
        if let Some(args) = ty.rsactor("ActorRef") {
            return match args.first() {
                Some(target @ Ty::Decl { id, .. }) => Receiver::Actor {
                    to: Endpoint::Actor(*id),
                    resolution: target.resolution(),
                },
                Some(Ty::External { path, inferred, .. }) => Receiver::Actor {
                    to: Endpoint::ExternalActor(path.clone()),
                    resolution: name_resolution(*inferred),
                },
                Some(other) => {
                    Receiver::Unsupported(format!("ActorRef<{}>", other.label(self.b.index)))
                }
                None => Receiver::Unknown,
            };
        }
        if let Some((name, args)) = ty.handler_trait() {
            // The first two only compile with a trait of the application's own.
            if name.starts_with("Weak")
                || !HANDLER_SENDS.contains(&method)
                || args.iter().any(Ty::has_generic)
            {
                return Receiver::Unsupported(ty.auto_deref().label(self.b.index));
            }
            return match handler_sig(name, args) {
                Some(sig) => Receiver::Handlers(sig),
                None => Receiver::Unknown,
            };
        }
        let ty = ty.auto_deref();
        if self.holds_no_actor(ty, &mut HashSet::new()) {
            return Receiver::Unrelated;
        }
        match ty {
            // `LazyLock<ActorRef<Router>>`: derefs to the reference, but is
            // not one of the types `auto_deref` follows. A trait with a method
            // of this name may be implemented for the others.
            Ty::Std { .. } | Ty::Tuple(_) | Ty::Slice(_) | Ty::Iter(_) | Ty::Rsactor { .. } => {
                Receiver::Unsupported(format!("`{}`", ty.label(self.b.index)))
            }
            Ty::Decl { id, .. } => {
                let name = &self.b.index.decls[*id].name;
                Receiver::Unsupported(format!("wrapper type `{name}`"))
            }
            Ty::External {
                path,
                unseen: Some(_),
                ..
            } => Receiver::Unsupported(format!("`{path}`, which no scanned file declares")),
            Ty::External { path, .. } => {
                Receiver::Unsupported(format!("`{path}`, outside the declaration scope"))
            }
            Ty::Generic(name) => Receiver::Unsupported(format!("generic parameter `{name}`")),
            Ty::Dyn(_)
            | Ty::ImplTrait(_)
            | Ty::Future(_)
            | Ty::Unknown { .. }
            | Ty::Written(_)
            | Ty::Ref(_) => Receiver::Unknown,
        }
    }

    /// Whether the type and everything in it is known, and none of it is a
    /// reference to an actor. A send on any other type may reach one and is
    /// reported, so only what is known to be harmless is listed here: a generic
    /// parameter, a trait object or a type of a crate that is not scanned is not.
    fn holds_no_actor(&self, ty: &Ty, seen: &mut HashSet<DeclId>) -> bool {
        match ty {
            Ty::Rsactor { name, .. }
                if matches!(name.as_str(), "ActorRef" | "ActorWeak" | "BoxFuture") =>
            {
                false
            }
            Ty::Rsactor { args, .. } | Ty::Std { args, .. } | Ty::Tuple(args) => {
                args.iter().all(|a| self.holds_no_actor(a, seen))
            }
            Ty::Ref(t) | Ty::Slice(t) | Ty::Iter(t) => self.holds_no_actor(t, seen),
            // The declaration that was guessed has other fields, and the
            // `Deref` of the type itself is not recorded for it.
            Ty::Decl { inferred: true, .. } => false,
            Ty::Decl { id, args, .. } => {
                let decl = &self.b.index.decls[*id];
                matches!(decl.kind, DeclKind::Struct | DeclKind::Enum)
                    // A method call may go to what it dereferences to.
                    && !self.b.deref_impls.contains(id)
                    // `Retry::new(..)` does not show the `H` of a `Retry<H>`.
                    && args.len() == decl.generics.len()
                    && args.iter().all(|a| self.holds_no_actor(a, seen))
                    && (!seen.insert(*id)
                        || self
                            .field_lists(*id, args, |_| true)
                            .iter()
                            .flatten()
                            .all(|(_, field)| self.holds_no_actor(field, seen)))
            }
            // A constant: `Item = T` is only written for a trait.
            Ty::Written(_) => true,
            _ => false,
        }
    }

    // ----- reporting and edges --------------------------------------------

    fn location(&self, span: proc_macro2::Span) -> Location {
        location_of(self.place.file, span, self.b.base)
    }

    fn report(&mut self, category: Category, location: Location, detail: String) {
        let sender = self.b.endpoint_display(&self.sender);
        let sender = Some(sender.as_str());
        self.b.report.push(category, location, sender, detail);
    }

    fn handled_by_some_actor(&self, message: &Ty) -> bool {
        self.b
            .actors
            .values()
            .any(|a| !a.handling(message, self.b.index).replies.is_empty())
    }

    /// A method call named like a send: classify its receiver, then record
    /// an edge or a report entry.
    fn send(&mut self, mc: &ExprMethodCall, method: &str, ask: bool) {
        let index = self.b.index;
        let location = self.location(mc.method.span());
        let receiver_ty = self.type_of(&mc.receiver);
        // A message typed by a generic parameter (`M`, `S::Next`, `Vec<T>`) is
        // not a type an actor could be compared with. A declared type is, even
        // if one of its arguments is a parameter.
        let message = mc
            .args
            .first()
            .and_then(|arg| self.message_of(arg))
            .filter(|(ty, _)| matches!(ty, Ty::Decl { .. }) || !ty.has_generic())
            .filter(|(_, resolution)| *resolution != Resolution::Unresolved);
        let (message_key, message_label, message_resolution) = match &message {
            Some((ty, resolution)) => {
                let key = ty.full_key(index);
                (Some(key), Some(ty.label(index)), *resolution)
            }
            None => (None, None, Resolution::Unresolved),
        };
        let variant = (method != "tell" && method != "ask").then(|| method.to_string());
        let kind = if ask { EdgeKind::Ask } else { EdgeKind::Tell };
        let shown_message = message_label.clone().unwrap_or_else(|| "?".to_string());

        match self.classify(receiver_ty.as_ref(), method) {
            Receiver::Actor { to, resolution } => {
                let decl = match &to {
                    Endpoint::Actor(id) => Some(*id),
                    _ => None,
                };
                let infos = decl.map_or_else(Vec::new, |id| self.b.actor_infos(id));
                let mut replies: Vec<Option<Ty>> = Vec::new();
                let mut untold = false;
                if let Some((ty, _)) = &message {
                    for handling in infos.iter().map(|info| info.handling(ty, index)) {
                        replies.extend(handling.replies.into_iter().cloned());
                        untold |= handling.untold;
                    }
                }
                let unhandled = replies.is_empty();
                // Several handlers fit a message whose arguments are not all
                // known; which reply comes back depends on them.
                let reply = replies.into_iter().collect::<Option<Vec<Ty>>>();
                let reply = reply
                    .and_then(|replies| agree(replies, index))
                    .filter(|reply| !reply.has_generic())
                    .map(|reply| reply.label(index));
                let known = !infos.is_empty() && !infos.iter().any(|info| info.open);
                if let (true, Some(key), Some(id)) = (known, &message_key, decl) {
                    if unhandled {
                        let actor = index.decl_path(id);
                        let detail = if untold {
                            format!(
                                "cannot tell whether `{actor}` handles `{key}`: the type of a \
                                 message it handles is not known"
                            )
                        } else {
                            format!(
                                "`{actor}` does not handle `{key}`; the receiver or the \
                                 message was misjudged"
                            )
                        };
                        self.report(Category::CrossCheck, location.clone(), detail);
                    }
                }
                if message_key.is_none() {
                    self.report(
                        Category::UnresolvedEdge,
                        location.clone(),
                        format!(".{method}(..): message type not determined"),
                    );
                }
                self.add_send(
                    to,
                    kind,
                    variant,
                    message_key,
                    message_label,
                    reply,
                    resolution,
                    message_resolution,
                    location,
                );
            }
            Receiver::Handlers(sig) => {
                match &message {
                    Some((ty, _)) => {
                        if sig.message.compare(ty, index) == Compared::Different {
                            self.report(
                                Category::CrossCheck,
                                location.clone(),
                                format!(
                                    "handler for `{}` is sent `{}`; the receiver or the message \
                                     was misjudged",
                                    sig.message.full_key(index),
                                    ty.full_key(index)
                                ),
                            );
                        }
                    }
                    None => self.report(
                        Category::UnresolvedEdge,
                        location.clone(),
                        format!(".{method}(..): message type not determined"),
                    ),
                }
                let reply = sig.reply.as_ref().filter(|r| !is_unit(r));
                let reply = reply.map(|r| r.label(index));
                let resolution = sig.resolution();
                self.add_send(
                    Endpoint::Handlers(sig),
                    kind,
                    variant,
                    message_key,
                    message_label,
                    reply,
                    resolution,
                    message_resolution,
                    location,
                );
            }
            Receiver::Unrelated => {}
            Receiver::Unsupported(what) => self.report(
                Category::UnsupportedReceiver,
                location,
                format!(".{method}({shown_message}) on {what}"),
            ),
            Receiver::Unknown => match &message {
                Some((ty, _)) if self.handled_by_some_actor(ty) => {
                    let sender_id = self.b.endpoint_id(&self.sender);
                    self.report(
                        Category::UnresolvedEdge,
                        location.clone(),
                        format!(".{method}({shown_message}): receiver not determined"),
                    );
                    self.add_send(
                        Endpoint::Unknown(sender_id),
                        kind,
                        variant,
                        message_key,
                        message_label,
                        None,
                        Resolution::Unresolved,
                        message_resolution,
                        location,
                    );
                }
                _ => self.report(
                    Category::Unclassified,
                    location,
                    format!(
                        ".{method}({shown_message}): neither the receiver nor a handled \
                         message could be determined"
                    ),
                ),
            },
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn add_send(
        &mut self,
        to: Endpoint,
        kind: EdgeKind,
        variant: Option<String>,
        message: Option<String>,
        message_label: Option<String>,
        reply: Option<String>,
        receiver_resolution: Resolution,
        message_resolution: Resolution,
        location: Location,
    ) {
        let from = self.sender.clone();
        self.b.add_edge(
            &from,
            &to,
            EdgeData {
                kind,
                variant,
                message,
                message_label,
                reply,
                receiver_resolution,
                message_resolution,
                location,
            },
        );
    }

    // ----- spawn -----------------------------------------------------------

    /// `Some((name, resolved))` when the path is an rsactor spawn, or is named
    /// like one but does not resolve (`resolved == false`).
    /// `tokio::spawn`, `task::spawn` and local `fn spawn` resolve elsewhere
    /// and are not candidates. Neither is an associated function such as
    /// `Writer::spawn(..)` or `Self::spawn(..)`: rsactor's spawns are free
    /// functions.
    fn spawn_fn(&self, path: &ExprPath) -> Option<(String, bool)> {
        if path.qself.is_some() {
            return None;
        }
        self.spawn_name(&segments_of(&path.path), path.path.leading_colon.is_some())
    }

    /// [`Walker::spawn_fn`] for the callee's path. The name is rsactor's, not
    /// the one written: `use rsactor::spawn as start;`.
    fn spawn_name(&self, segments: &[String], leading_colon: bool) -> Option<(String, bool)> {
        if self.is_binding(segments, leading_colon) {
            return None;
        }
        let resolved = self.resolve_segments(segments, leading_colon, Namespace::Value);
        match resolved.map(|resolved| resolved.res) {
            Some(Res::Rsactor(name)) if SPAWN_FNS.contains(&name.as_str()) => Some((name, true)),
            // rsactor's under one `cfg` only.
            Some(Res::Ambiguous(all)) => all.into_iter().find_map(|res| match res {
                Res::Rsactor(name) if SPAWN_FNS.contains(&name.as_str()) => Some((name, false)),
                _ => None,
            }),
            None | Some(Res::Unseen { .. }) => {
                let (last, prefix) = segments.split_last()?;
                let associated = prefix.first().is_some_and(|first| {
                    first == "Self"
                        || self.generics.contains(first)
                        || self
                            .resolve_segments(prefix, leading_colon, Namespace::Type)
                            .is_some_and(|r| matches!(r.res, Res::Decl(_)))
                });
                (!associated && SPAWN_FNS.contains(&last.as_str())).then(|| (last.clone(), false))
            }
            Some(_) => None,
        }
    }

    /// The spawned type by turbofish, annotation, or a literal of a
    /// `#[derive(Actor)]` type that is no other actor's `type Args`. It is a
    /// guess if another one takes `Args` that may be anything. `arg` is the
    /// first argument, if the function is called.
    fn spawn_target(
        &self,
        path: &ExprPath,
        arg: Option<&Expr>,
        annotation: Option<&syn::Type>,
    ) -> Option<Ty> {
        let last = path.path.segments.last()?;
        if let PathArguments::AngleBracketed(angle) = &last.arguments {
            if let Some(GenericArgument::Type(ty)) = angle.args.first() {
                return Some(self.resolve_ty(ty));
            }
        }
        if let Some(target) = annotation.and_then(|a| actor_ref_target(self.param_ty(a))) {
            return Some(target);
        }
        let id = self.literal_struct(arg?)?;
        let (others, inferred) = self.args_of(id);
        if !self.derives_actor(id) || !others.is_empty() {
            return None;
        }
        Some(Ty::Decl {
            id,
            args: Vec::new(),
            inferred,
        })
    }

    fn derives_actor(&self, id: DeclId) -> bool {
        self.b.actor_infos(id).iter().any(|info| info.derive)
    }

    /// Actors other than `id` whose `type Args` is `id`, or may be going by its
    /// name, and whether there is one whose `type Args` may be any type
    /// (`type Args = S`). That one fits every literal in the package.
    fn args_of(&self, id: DeclId) -> (Vec<String>, bool) {
        let index = self.b.index;
        let spawned = Ty::Decl {
            id,
            args: Vec::new(),
            inferred: false,
        };
        let own = index.alternatives(id);
        let mut named = Vec::new();
        let mut any_type = false;
        for (other, info) in &self.b.actors {
            if own.contains(other) {
                continue;
            }
            let args = info.args.iter().map(|(ty, _)| ty);
            let mut args = args.filter(|ty| ty.compare(&spawned, index) != Compared::Different);
            any_type |= args.clone().any(Ty::is_nameless);
            if args.any(|ty| !ty.is_nameless()) {
                named.push(index.decl_path(*other));
            }
        }
        (named, any_type)
    }

    /// Visits a call. `annotation` is the type of the `let` it initializes.
    fn walk_call(&mut self, call: &ExprCall, annotation: Option<&syn::Type>) {
        if let Expr::Path(path) = &*call.func {
            self.spawn(path, call.args.first(), annotation);
            self.ufcs(path);
        } else {
            self.visit_expr(&call.func);
        }
        for arg in &call.args {
            self.visit_expr(arg);
        }
    }

    /// Spawn judgement: turbofish, then the binding annotation, then a struct
    /// literal of a `#[derive(Actor)]` type; otherwise report. Nothing happens
    /// if `path` is no spawn function. `arg` as in [`Walker::spawn_target`].
    fn spawn(&mut self, path: &ExprPath, arg: Option<&Expr>, annotation: Option<&syn::Type>) {
        let Some((name, resolved)) = self.spawn_fn(path) else {
            return;
        };
        let Some(last) = path.path.segments.last() else {
            return;
        };
        let location = self.location(last.ident.span());
        if !resolved {
            self.report(
                Category::UnresolvedSpawn,
                location,
                format!("`{name}(..)` does not resolve, so it is not known to be rsactor's"),
            );
            return;
        }
        let variant = (name != "spawn").then(|| name.clone());
        if let Some(target) = self.spawn_target(path, arg, annotation) {
            self.spawn_edge(target, variant, location);
            return;
        }
        let ambiguous = arg
            .and_then(|arg| self.literal_struct(arg))
            .filter(|id| self.derives_actor(*id))
            .map(|id| (self.b.index.decl_path(id), self.args_of(id).0));
        let detail = match ambiguous {
            Some((key, others)) if !others.is_empty() => format!(
                "`{name}({key} {{ .. }})`: `{key}` derives `Actor`, but is or may be \
                 `type Args` of {} too",
                others.join(", ")
            ),
            _ => format!(
                "`{name}(..)` without a type argument; the spawned actor cannot be determined"
            ),
        };
        self.report(Category::UnresolvedSpawn, location, detail);
    }

    fn spawn_edge(&mut self, target: Ty, variant: Option<String>, location: Location) {
        let resolution = target.resolution();
        let to = match target {
            Ty::Decl { id, .. } => Endpoint::Actor(id),
            Ty::External { path, .. } => Endpoint::ExternalActor(path),
            other => {
                let label = other.label(self.b.index);
                self.report(
                    Category::UnresolvedSpawn,
                    location,
                    format!("spawns `{label}`, which is not a concrete actor type"),
                );
                return;
            }
        };
        let from = self.sender.clone();
        self.b.add_edge(
            &from,
            &to,
            EdgeData::structural(EdgeKind::Spawn, variant, resolution, location),
        );
    }

    /// `L { .. }`, `L` or `L(..)` where `L` resolves exactly to a struct.
    fn literal_struct(&self, expr: &Expr) -> Option<DeclId> {
        let (path, ns) = match expr {
            Expr::Struct(s) => (&s.path, Namespace::Type),
            Expr::Path(p) => (&p.path, Namespace::Value),
            Expr::Call(c) => match &*c.func {
                Expr::Path(p) => (&p.path, Namespace::Value),
                _ => return None,
            },
            _ => return None,
        };
        let resolved = self.resolve_path(path, ns)?;
        match resolved.res {
            Res::Decl(id)
                if !resolved.inferred && self.b.index.decls[id].kind == DeclKind::Struct =>
            {
                Some(id)
            }
            _ => None,
        }
    }

    // ----- token fallbacks -------------------------------------------------

    /// `ActorRef::tell(&r, m)` and friends, called or passed on: reported, not
    /// judged.
    fn ufcs(&mut self, path: &ExprPath) {
        let Some(last) = path.path.segments.last() else {
            return;
        };
        // `<ActorRef<Router>>::tell`
        let written = path.qself.as_ref().and_then(|qself| {
            let ty = self.resolve_ty(&qself.ty);
            let sends = ty.rsactor("ActorRef").is_some() || ty.handler_trait().is_some();
            sends.then(|| format!("<{}>", ty.label(self.b.index)))
        });
        let segments = segments_of(&path.path);
        let leading_colon = path.path.leading_colon.is_some();
        let root = match (written, segments.as_slice()) {
            (Some(root), [.., method]) if is_send(method) => root,
            (None, [.., root, _]) if self.is_ufcs_send(&segments, leading_colon) => root.clone(),
            _ => return,
        };
        let location = self.location(last.ident.span());
        self.report(
            Category::Ufcs,
            location,
            format!("`{root}::{}(..)` is not judged in v1", last.ident),
        );
    }

    /// The path of a send method: one of [`UFCS_ROOTS`] in front of its name,
    /// or an alias of one.
    fn is_ufcs_send(&self, segments: &[String], leading_colon: bool) -> bool {
        let [prefix @ .., root, method] = segments else {
            return false;
        };
        let prefix = &segments[..=prefix.len()];
        let is_root = |name: &String| UFCS_ROOTS.contains(&name.as_str());
        is_send(method)
            && (is_root(root)
                || self
                    .resolve_segments(prefix, leading_colon, Namespace::Type)
                    .is_some_and(|resolved| {
                        let mut all = resolved.res.candidates().iter();
                        all.any(|res| matches!(res, Res::Rsactor(name) if is_root(name)))
                    }))
    }

    /// Macro arguments are opaque to the AST visitor: find sends and rsactor
    /// spawns among the calls in the tokens, including nested groups, and
    /// report them with their location.
    fn macro_candidates(&mut self, name: &str, tokens: TokenStream) {
        let mut found = Vec::new();
        scan_tokens(tokens, &mut found);
        for (call, span) in found {
            let shown = match call {
                TokenCall::Method(method) if is_send(&method) => format!(".{method}"),
                TokenCall::Path(segments, leading_colon)
                    if self.is_ufcs_send(&segments, leading_colon)
                        || self.spawn_name(&segments, leading_colon).is_some() =>
                {
                    segments.join("::")
                }
                _ => continue,
            };
            let location = self.location(span);
            self.report(
                Category::MacroCandidate,
                location,
                format!("`{shown}(..)` inside `{name}!`"),
            );
        }
    }
}

fn segments_of(path: &syn::Path) -> Vec<String> {
    path.segments.iter().map(|s| s.ident.to_string()).collect()
}

/// `ty` as obtained from something that was itself inferred, or not.
fn marked(ty: Ty, inferred: bool) -> Ty {
    if inferred {
        ty.into_inferred()
    } else {
        ty
    }
}

/// `T` for a `&T`.
fn unreferenced(ty: Ty) -> Ty {
    match ty {
        Ty::Ref(inner) => *inner,
        other => other,
    }
}

fn field_named(fields: &FieldList, member: &Member) -> Option<Ty> {
    let name = match member {
        Member::Named(ident) => ident.to_string(),
        Member::Unnamed(i) => i.index.to_string(),
    };
    let field = fields.iter().find(|(field, _)| *field == name);
    field.map(|(_, ty)| ty.clone())
}

/// The name [`FieldList`] gives a field of a tuple struct.
fn is_position(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_digit())
}

/// Where the value of a block starts in its statements. It is the last one, or
/// several in a row that are each under a `cfg`:
/// `{ #[cfg(unix)] { a } #[cfg(not(unix))] { b } }`.
fn first_tail(stmts: &[&Stmt]) -> usize {
    let under_cfg =
        |stmt: &&&Stmt| matches!(stmt, Stmt::Expr(_, None)) && has_cfg(stmt_attrs(stmt));
    let several = stmts.iter().rev().take_while(under_cfg).count();
    stmts.len() - several.max(1).min(stmts.len())
}

/// What a call found in macro tokens is written as.
enum TokenCall {
    /// `.method(..)`
    Method(String),
    /// `path::to::f(..)`, and whether it starts with `::`.
    Path(Vec<String>, bool),
}

/// Every call in the tokens, `f::<T>(..)` included.
fn scan_tokens(tokens: TokenStream, found: &mut Vec<(TokenCall, proc_macro2::Span)>) {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    for (i, tree) in trees.iter().enumerate() {
        match tree {
            TokenTree::Group(group) => scan_tokens(group.stream(), found),
            TokenTree::Ident(ident) if arguments_follow(&trees[i + 1..]) => {
                let call = if i > 0 && is_punct(&trees[i - 1], '.') {
                    Some(TokenCall::Method(ident.to_string()))
                } else {
                    path_ending_at(&trees, i)
                };
                found.extend(call.map(|call| (call, ident.span())));
            }
            _ => {}
        }
    }
}

fn is_punct(tree: &TokenTree, c: char) -> bool {
    matches!(tree, TokenTree::Punct(p) if p.as_char() == c)
}

/// `(..)`, or `::<..>(..)`.
fn arguments_follow(trees: &[TokenTree]) -> bool {
    let mut rest = trees;
    if let [a, b, c, tail @ ..] = trees {
        if is_punct(a, ':') && is_punct(b, ':') && is_punct(c, '<') {
            let mut depth = 1;
            let close = tail.iter().enumerate().position(|(i, tree)| {
                if is_punct(tree, '<') {
                    depth += 1;
                } else if is_punct(tree, '>') && !(i > 0 && is_punct(&tail[i - 1], '-')) {
                    // The `>` of `->` closes nothing.
                    depth -= 1;
                }
                depth == 0
            });
            rest = close.map_or(&[], |at| &tail[at + 1..]);
        }
    }
    matches!(rest.first(), Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Parenthesis)
}

/// Whether the `>` at `at` is that of a `=>`.
fn ends_arrow(trees: &[TokenTree], at: usize) -> bool {
    at > 0 && is_punct(&trees[at - 1], '=')
}

/// Where the `::<..>` that ends at `close` opens. `None` if the `>` ends
/// something else: `<T as X>::f(..)`.
fn turbofish_start(trees: &[TokenTree], close: usize) -> Option<usize> {
    let mut depth = 0;
    let open = (0..=close).rev().find(|&at| {
        if is_punct(&trees[at], '<') {
            depth -= 1;
        } else if is_punct(&trees[at], '>') && !(at > 0 && is_punct(&trees[at - 1], '-')) {
            depth += 1;
        }
        depth == 0
    })?;
    let turbofish = open >= 2 && is_punct(&trees[open - 1], ':') && is_punct(&trees[open - 2], ':');
    turbofish.then_some(open)
}

/// The path whose last segment is the identifier at `end`, without the
/// arguments of its segments. `None` when nothing that has such a path is
/// called: `<T as X>::f(..)`, `fn f(..)`.
fn path_ending_at(trees: &[TokenTree], end: usize) -> Option<TokenCall> {
    let mut segments = vec![trees[end].to_string()];
    let mut start = end;
    while start >= 2 && is_punct(&trees[start - 1], ':') && is_punct(&trees[start - 2], ':') {
        match start.checked_sub(3).map(|at| &trees[at]) {
            // Not the `return` of `return ::rsactor::spawn(..)`.
            Some(TokenTree::Ident(ident))
                if syn::parse_str::<syn::PathSegment>(&ident.to_string()).is_ok() =>
            {
                segments.insert(0, ident.to_string());
                start -= 3;
            }
            // `ActorRef::<Router>::tell(..)`
            Some(tree) if is_punct(tree, '>') && !ends_arrow(trees, start - 3) => {
                start = turbofish_start(trees, start - 3)?;
            }
            // `Kind::Main => ::rsactor::spawn(..)` included.
            _ => return Some(TokenCall::Path(segments, true)),
        }
    }
    let declared = start > 0 && matches!(&trees[start - 1], TokenTree::Ident(i) if i == "fn");
    (!declared).then_some(TokenCall::Path(segments, false))
}

/// `(name, args)` of a std type, by its last path segment.
fn std_parts(ty: &Ty) -> Option<(&str, &[Ty])> {
    match ty {
        Ty::Std { path, args } => Some((last_segment(path), args)),
        _ => None,
    }
}

/// The `T` of a lock guard or a lazy cell. None of them is `Clone`, so
/// `.clone()` clones the `T`, and `*x` is the `T`.
fn guarded(ty: &Ty) -> Option<&Ty> {
    let (Ty::Std { path, args } | Ty::External { path, args, .. }) = ty else {
        return None;
    };
    let name = last_segment(path);
    if matches!(name, "LazyLock" | "LazyCell") {
        return args.first();
    }
    // `MutexGuard<T>`, and `OwnedMappedMutexGuard<T, U>` of tokio, which gives
    // the `U`. The others of tokio and parking_lot are named and built alike.
    let guard = name.ends_with("Guard") && (name.contains("Mutex") || name.contains("RwLock"));
    let borrowed = matches!(
        path.as_str(),
        "std::cell::Ref" | "std::cell::RefMut" | "tokio::sync::watch::Ref"
    );
    args.last().filter(|_| guard || borrowed)
}

/// The type `.clone()` and friends return: `T` for a `&T`, unless `T` cannot
/// be cloned by value and the reference itself is copied.
fn cloned(receiver: &Ty, method: &str) -> Ty {
    let mut inner = receiver;
    while let Ty::Ref(target) = inner {
        inner = target;
    }
    if let Some(target) = guarded(inner) {
        return cloned(target, method);
    }
    let std = |path: &str, args: Vec<Ty>| Ty::Std {
        path: path.to_string(),
        args,
    };
    match inner {
        // One that is inferred is a `Ty::External`.
        Ty::Std { path, .. } | Ty::External { path, .. } => {
            let owned = match path.as_str() {
                "str" => "std::string::String",
                "std::path::Path" => "std::path::PathBuf",
                "std::ffi::OsStr" => "std::ffi::OsString",
                "std::ffi::CStr" => "std::ffi::CString",
                _ => return inner.clone(),
            };
            if method == "to_owned" {
                let inferred = inner.resolution() == Resolution::Inferred;
                marked(std(owned, Vec::new()), inferred)
            } else {
                receiver.clone()
            }
        }
        Ty::Slice(elem) if method == "to_owned" => std("std::vec::Vec", vec![(**elem).clone()]),
        Ty::Slice(_) | Ty::Dyn(_) => receiver.clone(),
        _ => inner.clone(),
    }
}

/// Element type when iterating a value with `for` or `into_iter()`.
fn elem_of(ty: &Ty) -> Option<Ty> {
    let ty = ty.auto_deref();
    if let Ty::Iter(inner) = ty {
        return Some((**inner).clone());
    }
    if let Ty::Slice(inner) = ty {
        return Some((**inner).clone());
    }
    match std_parts(ty)? {
        ("Vec" | "VecDeque" | "HashSet" | "BTreeSet" | "Option", args) => args.first().cloned(),
        ("HashMap" | "BTreeMap", args) if args.len() == 2 => Some(Ty::Tuple(args.to_vec())),
        _ => None,
    }
}

fn option(inner: Ty) -> Ty {
    Ty::Std {
        path: "std::option::Option".to_string(),
        args: vec![inner],
    }
}

fn boxed_dyn(name: &str, args: &[Ty]) -> Ty {
    Ty::Std {
        path: "std::boxed::Box".to_string(),
        args: vec![Ty::Dyn(vec![Ty::Rsactor {
            name: name.to_string(),
            args: args.to_vec(),
        }])],
    }
}

/// The `&T` that a method of a container gives. The `&` is left out, like that
/// of `&x`, unless `T` is a reference or a smart pointer itself: `cloned` and
/// `*x` take one of them away, and it has to be this `&`.
fn borrowed(ty: Ty) -> Ty {
    if std::ptr::eq(ty.auto_deref(), &ty) {
        ty
    } else {
        Ty::Ref(Box::new(ty))
    }
}

/// `T::Target`, for the types of std that `as_deref` is used on.
fn deref_target(ty: Ty) -> Option<Ty> {
    match ty {
        Ty::Ref(inner) => Some(*inner),
        Ty::Std { path, mut args } => match path.as_str() {
            "std::boxed::Box" | "std::sync::Arc" | "std::rc::Rc" => args.pop(),
            "std::vec::Vec" => args.pop().map(|t| Ty::Slice(Box::new(t))),
            "std::string::String" => Some(Ty::Std {
                path: "str".to_string(),
                args,
            }),
            _ => None,
        },
        _ => None,
    }
}

/// The built-in return type table for rsactor, Option/Result, std
/// collections and iterators.
fn method_return(receiver: &Ty, method: &str) -> Option<Ty> {
    match method {
        // rsactor's, or a method of the application's own.
        "clone_boxed"
            if receiver.handler_trait().is_none()
                && receiver.rsactor("ActorRef").is_none()
                && receiver.rsactor("ActorWeak").is_none() =>
        {
            return None;
        }
        "clone" | "clone_boxed" | "to_owned" => {
            return Some(match receiver {
                // The clone of a `&&T` is a `&T`.
                Ty::Ref(inner) if matches!(**inner, Ty::Ref(_)) => (**inner).clone(),
                _ => cloned(receiver, method),
            });
        }
        "downgrade" => {
            if let Some(args) = receiver.rsactor("ActorRef") {
                return Some(Ty::Rsactor {
                    name: "ActorWeak".to_string(),
                    args: args.to_vec(),
                });
            }
            return match receiver.handler_trait() {
                Some(("TellHandler", args)) => Some(boxed_dyn("WeakTellHandler", args)),
                Some(("AskHandler", args)) => Some(boxed_dyn("WeakAskHandler", args)),
                _ => None,
            };
        }
        "upgrade" => {
            if let Some(args) = receiver.rsactor("ActorWeak") {
                return Some(option(Ty::Rsactor {
                    name: "ActorRef".to_string(),
                    args: args.to_vec(),
                }));
            }
            return match receiver.handler_trait() {
                Some(("WeakTellHandler", args)) => Some(option(boxed_dyn("TellHandler", args))),
                Some(("WeakAskHandler", args)) => Some(option(boxed_dyn("AskHandler", args))),
                _ => None,
            };
        }
        _ => {}
    }

    let target = receiver.auto_deref();
    if let Ty::Iter(elem) = target {
        let elem = (**elem).clone();
        return match method {
            "enumerate" => Some(Ty::Iter(Box::new(Ty::Tuple(vec![
                Ty::Std {
                    path: "usize".to_string(),
                    args: Vec::new(),
                },
                elem,
            ])))),
            "cloned" | "copied" => Some(Ty::Iter(Box::new(unreferenced(elem)))),
            "filter" | "skip" | "take" | "rev" | "peekable" | "skip_while" | "take_while"
            | "step_by" | "into_iter" | "iter" => Some(Ty::Iter(Box::new(elem))),
            "next" | "last" | "nth" | "find" | "min" | "max" => Some(option(elem)),
            _ => None,
        };
    }
    let (name, args) = std_parts(target).or_else(|| match target {
        Ty::Slice(_) => Some(("slice", &[][..])),
        _ => None,
    })?;
    let first = || match target {
        Ty::Slice(inner) => Some((**inner).clone()),
        _ => args.first().cloned(),
    };
    let iter = |t| Ty::Iter(Box::new(t));
    let method = match receiver {
        // Of a `&Vec<T>` or a `&[T]`.
        Ty::Ref(_) if method == "into_iter" => "iter",
        _ => method,
    };
    match (name, method) {
        (
            "Option" | "Result",
            "unwrap" | "expect" | "unwrap_or" | "unwrap_or_default" | "unwrap_or_else",
        ) => first(),
        ("Option", "ok_or" | "ok_or_else") => first().map(|t| Ty::Std {
            path: "std::result::Result".to_string(),
            args: vec![t, Ty::undetermined()],
        }),
        ("Option", "cloned" | "copied") => first().map(|t| option(unreferenced(t))),
        ("Option", "take") => Some(target.clone()),
        ("Option", "as_ref" | "as_mut") => first().map(|t| option(borrowed(t))),
        ("Option", "as_deref") => {
            let target = first().and_then(deref_target);
            target.map(|t| option(Ty::Ref(Box::new(t))))
        }
        (
            "Vec" | "VecDeque" | "slice",
            "get" | "get_mut" | "first" | "last" | "first_mut" | "last_mut",
        ) => first().map(|t| option(borrowed(t))),
        // `(&K, &V)`
        ("HashMap" | "BTreeMap", "iter" | "iter_mut") if args.len() == 2 => Some(iter(Ty::Tuple(
            args.iter().cloned().map(borrowed).collect(),
        ))),
        (_, "iter" | "iter_mut") => elem_of(target).map(borrowed).map(iter),
        (_, "into_iter" | "drain") => elem_of(target).map(iter),
        ("HashMap" | "BTreeMap", "get" | "get_mut") => {
            args.get(1).cloned().map(|t| option(borrowed(t)))
        }
        ("HashMap" | "BTreeMap", "values" | "values_mut") => {
            args.get(1).cloned().map(borrowed).map(iter)
        }
        ("HashMap" | "BTreeMap", "into_values") => args.get(1).cloned().map(iter),
        ("HashMap" | "BTreeMap", "keys") => args.first().cloned().map(borrowed).map(iter),
        ("HashMap" | "BTreeMap", "into_keys") => args.first().cloned().map(iter),
        _ => None,
    }
}

/// `(ActorRef<Y>, _)` or `ActorRef<Y>` → `Y`.
fn actor_ref_target(ty: Ty) -> Option<Ty> {
    let first = match ty {
        Ty::Tuple(mut items) if !items.is_empty() => items.swap_remove(0),
        other => other,
    };
    match first {
        Ty::Rsactor { name, mut args } if name == "ActorRef" && !args.is_empty() => {
            Some(args.swap_remove(0))
        }
        _ => None,
    }
}

fn strip(expr: &Expr) -> &Expr {
    match expr {
        Expr::Paren(p) => strip(&p.expr),
        Expr::Group(g) => strip(&g.expr),
        other => other,
    }
}

fn is_self(expr: &Expr) -> bool {
    matches!(strip(expr), Expr::Path(p) if p.path.is_ident("self"))
}

impl<'ast> Visit<'ast> for Walker<'_, '_, '_, '_> {
    /// A statement under `#[cfg(test)]` is no more part of the application
    /// than an item is.
    fn visit_stmt(&mut self, stmt: &'ast Stmt) {
        if !is_cfg_test(stmt_attrs(stmt)) {
            visit::visit_stmt(self, stmt);
        }
    }

    /// A block-level `use` or item is visible in the whole block.
    fn visit_block(&mut self, block: &'ast syn::Block) {
        self.blocks.push(block_items(block));
        self.scopes.push(Scope::new());
        visit::visit_block(self, block);
        self.scopes.pop();
        self.blocks.pop();
    }

    /// The initializer is walked and typed before the pattern binds, so
    /// `let w = w.clone();` sees the outer `w`.
    fn visit_local(&mut self, local: &'ast Local) {
        let annotation = match &local.pat {
            Pat::Type(typed) => Some(&*typed.ty),
            _ => None,
        };
        match &local.init {
            Some(init) => {
                match strip(&init.expr) {
                    Expr::Call(call) => self.walk_call(call, annotation),
                    _ => self.visit_expr(&init.expr),
                }
                let ty = self
                    .type_of(&init.expr)
                    .or_else(|| self.branch_type(&init.expr).flatten());
                if let Some((_, diverge)) = &init.diverge {
                    self.visit_expr(diverge);
                }
                self.bind_under(&local.attrs, &local.pat, ty);
            }
            None => self.bind_under(&local.attrs, &local.pat, None),
        }
    }

    fn visit_expr_call(&mut self, call: &'ast ExprCall) {
        self.walk_call(call, None);
    }

    /// A function passed on instead of called: `.map(spawn::<Router>)`.
    fn visit_expr_path(&mut self, path: &'ast ExprPath) {
        self.spawn(path, None, None);
        self.ufcs(path);
    }

    /// The receiver is walked before the closure hint is set: in
    /// `rs.iter().filter(|r| ..).for_each(|r| ..)` it contains another adapter
    /// call with a closure of its own.
    fn visit_expr_method_call(&mut self, mc: &'ast ExprMethodCall) {
        let method = mc.method.to_string();
        self.visit_expr(&mc.receiver);
        if ADAPTERS.contains(&method.as_str()) {
            if let Some(Expr::Closure(_)) = mc.args.first() {
                self.closure_hint = self.type_of(&mc.receiver).and_then(|t| elem_of(&t));
            }
        }
        let ask = send_kind(&method);
        if let Some(ask) = ask {
            self.send(mc, &method, ask);
        }
        if let Some(turbofish) = &mc.turbofish {
            self.visit_angle_bracketed_generic_arguments(turbofish);
        }
        for arg in &mc.args {
            self.visit_expr(arg);
        }
    }

    fn visit_expr_closure(&mut self, closure: &'ast ExprClosure) {
        let hint = self.closure_hint.take();
        self.scopes.push(Scope::new());
        for (i, input) in closure.inputs.iter().enumerate() {
            let ty = if i == 0 { hint.clone() } else { None };
            self.bind_pat(input, ty);
        }
        self.visit_expr(&closure.body);
        self.scopes.pop();
    }

    fn visit_expr_for_loop(&mut self, for_loop: &'ast ExprForLoop) {
        self.visit_expr(&for_loop.expr);
        let elem = self.type_of(&for_loop.expr).and_then(|ty| {
            // `for x in &xs` gives the items of `xs.iter()`.
            let by_ref = matches!(strip(&for_loop.expr), Expr::Reference(_));
            let items = method_return(&ty, if by_ref { "iter" } else { "into_iter" })?;
            elem_of(&items)
        });
        self.scopes.push(Scope::new());
        self.bind_pat(&for_loop.pat, elem);
        self.visit_block(&for_loop.body);
        self.scopes.pop();
    }

    /// `if let` bindings live in the then-branch only.
    fn visit_expr_if(&mut self, expr_if: &'ast ExprIf) {
        self.scopes.push(Scope::new());
        self.visit_expr(&expr_if.cond);
        self.visit_block(&expr_if.then_branch);
        self.scopes.pop();
        if let Some((_, else_branch)) = &expr_if.else_branch {
            self.visit_expr(else_branch);
        }
    }

    fn visit_expr_while(&mut self, expr_while: &'ast ExprWhile) {
        self.scopes.push(Scope::new());
        self.visit_expr(&expr_while.cond);
        self.visit_block(&expr_while.body);
        self.scopes.pop();
    }

    fn visit_expr_let(&mut self, expr_let: &'ast ExprLet) {
        self.visit_expr(&expr_let.expr);
        let ty = self.type_of(&expr_let.expr);
        self.bind_pat(&expr_let.pat, ty);
    }

    fn visit_expr_match(&mut self, expr_match: &'ast ExprMatch) {
        self.visit_expr(&expr_match.expr);
        let ty = self.type_of(&expr_match.expr);
        for arm in &expr_match.arms {
            if is_cfg_test(&arm.attrs) {
                continue;
            }
            self.scopes.push(Scope::new());
            // syn 3 carries a match guard inside the pattern (`Pat::Guard`).
            let (pat, guard) = match &arm.pat {
                Pat::Guard(g) => (&*g.pat, Some(&*g.guard)),
                other => (other, None),
            };
            self.bind_pat(pat, ty.clone());
            if let Some(guard) = guard {
                self.visit_expr(guard);
            }
            self.visit_expr(&arm.body);
            self.scopes.pop();
        }
    }

    /// Expression macros are re-parsed and walked as code; any other
    /// macro, or one whose tokens do not parse, gets the token scan.
    fn visit_macro(&mut self, mac: &'ast Macro) {
        let name = macro_name(mac);
        if name == "matches" {
            if let Some((expr, rest)) = first_macro_expr(&mac.tokens) {
                self.visit_expr(&expr);
                // The pattern may end in a guard.
                self.macro_candidates(&name, rest);
                return;
            }
        } else if EXPR_MACROS.contains(&name.as_str()) {
            let parsed = Punctuated::<Expr, Token![,]>::parse_terminated.parse2(mac.tokens.clone());
            if let Ok(exprs) = parsed {
                for expr in &exprs {
                    self.visit_expr(expr);
                }
                return;
            }
        }
        self.macro_candidates(&name, mac.tokens.clone());
    }

    /// `macro_rules!` in a function body: a template, not expressions.
    fn visit_item_macro(&mut self, item: &'ast ItemMacro) {
        self.macro_candidates(&item_macro_name(item), item.mac.tokens.clone());
    }

    /// A nested `fn` is its own sender, not part of the enclosing method,
    /// and cannot see the enclosing bindings. It does see block-level `use`
    /// declarations and other items.
    fn visit_item_fn(&mut self, f: &'ast ItemFn) {
        let path = format!("{}::{}", self.fn_path, f.sig.ident);
        let sender = fn_endpoint(self.b, self.place.krate, &path, None);
        let generics = type_params(&f.sig.generics);
        let blocks = self.blocks.clone();
        let mut nested = Walker::new(self.b, self.place, sender, path, generics, None);
        nested.blocks = blocks;
        nested.walk_fn(&f.sig, &f.block);
    }

    /// An `impl` inside a function body follows the same rules as a
    /// top-level one.
    fn visit_item_impl(&mut self, imp: &'ast ItemImpl) {
        scan_impl(self.b, self.place, imp, &self.blocks);
    }

    fn visit_item_trait(&mut self, t: &'ast ItemTrait) {
        let prefix = self.fn_path.clone();
        scan_trait(self.b, self.place, &prefix, t, &self.blocks);
    }
}
