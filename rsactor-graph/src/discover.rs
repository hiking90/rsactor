// Copyright 2022 Jeff Kim <hiking90@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Graph assembly: actors and handled messages, holds edges, type-erased
//! handler nodes and declared signatures. Call sites are scanned by
//! [`crate::calls`].

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

use proc_macro2::{Delimiter, Span, TokenStream, TokenTree};
use quote::ToTokens;
use syn::punctuated::Punctuated;
use syn::{Attribute, FnArg, ImplItem, Item, ItemImpl, Meta, ReturnType, Token};

use crate::crate_tree::{compact_tokens, is_cfg_test, location_of, ModId};
use crate::model::{
    ActorNode, Category, Edge, EdgeKind, ExternalActorNode, ExternalNode, FnNode, Graph,
    HandledMessage, HandlersNode, Location, Node, Report, Resolution, UnknownNode,
};
use crate::resolve::{type_params, DeclId, Index, Namespace, Res};
use crate::types::{name_resolution, Compared, Ty, TyCtx};

#[derive(Default)]
pub struct ActorInfo {
    pub open: bool,
    /// `#[derive(Actor)]`, which sets `type Args = Self`.
    pub derive: bool,
    /// `type Args` of every `impl Actor for X`, with its location. Several are
    /// `cfg` alternatives.
    pub args: Vec<(Ty, Location)>,
    pub messages: Vec<HandledMessage>,
    /// Message and reply type (`None` for `()`) of every entry in `messages`,
    /// for matching type-erased handlers.
    pub signatures: Vec<(Ty, Option<Ty>)>,
}

/// A node an edge can point at.
#[derive(Debug, Clone)]
pub enum Endpoint {
    Actor(DeclId),
    ExternalActor(String),
    Fn {
        target: String,
        path: String,
        owner: Option<String>,
    },
    External,
    Handlers(HandlerSig),
    /// The `?` receiver of one sender, identified by the sender's node id.
    Unknown(String),
}

/// `TellHandler<M>` or `AskHandler<M, R>`.
#[derive(Debug, Clone)]
pub struct HandlerSig {
    pub ask: bool,
    pub message: Ty,
    pub reply: Option<Ty>,
}

impl HandlerSig {
    /// The weaker judgement of the message and the reply.
    pub fn resolution(&self) -> Resolution {
        let reply = self.reply.iter().map(Ty::resolution);
        reply.fold(self.message.resolution(), Resolution::weakest)
    }
}

/// A function or method declared in the declaration scope. Its signature
/// states the return type, which needs no inference to read.
pub struct FnDecl<'a> {
    pub krate: usize,
    pub module: ModId,
    /// Generic parameters of the enclosing impl.
    pub impl_generics: Vec<String>,
    /// Arguments of the impl's self type, e.g. `[T]` for `impl<T> W<T>`.
    pub impl_self_args: Vec<Ty>,
    pub sig: &'a syn::Signature,
}

/// Collects nodes and edges while the scan runs.
pub struct Builder<'i, 'a> {
    pub index: &'i Index<'a>,
    pub base: &'i Path,
    pub report: &'i mut Report,
    pub actors: BTreeMap<DeclId, ActorInfo>,
    /// Types with an `impl Deref`/`DerefMut`: a method call on them may reach
    /// an `ActorRef` inside, so a send on them is never dropped.
    pub deref_impls: HashSet<DeclId>,
    /// Methods and associated functions by (type, name). Several entries
    /// mean several impls (inherent and trait) declare the name.
    pub methods: HashMap<(DeclId, String), Vec<FnDecl<'a>>>,
    /// Free functions by crate, module and name, like [`Res::Value`]. Several
    /// entries are `cfg` alternatives of the function or of its module.
    pub functions: HashMap<(usize, ModId, String), Vec<FnDecl<'a>>>,
    extra: BTreeMap<String, Node>,
    handlers: BTreeMap<String, (HandlerSig, String)>,
    /// Edges without their locations, and the locations of each.
    edges: BTreeMap<Edge, BTreeSet<Location>>,
}

/// Per-edge data beyond its endpoints.
pub struct EdgeData {
    pub kind: EdgeKind,
    pub variant: Option<String>,
    pub message: Option<String>,
    pub message_label: Option<String>,
    pub reply: Option<String>,
    pub receiver_resolution: Resolution,
    pub message_resolution: Resolution,
    pub location: Location,
}

impl EdgeData {
    /// Holds and spawn edges carry no message.
    pub fn structural(
        kind: EdgeKind,
        variant: Option<String>,
        receiver: Resolution,
        location: Location,
    ) -> Self {
        EdgeData {
            kind,
            variant,
            message: None,
            message_label: None,
            reply: None,
            receiver_resolution: receiver,
            message_resolution: Resolution::Exact,
            location,
        }
    }
}

impl<'i, 'a> Builder<'i, 'a> {
    /// Node id for an endpoint, registering the node on first use. Sender
    /// nodes (`fn`, `external`) exist only when an edge starts at them.
    pub fn endpoint_id(&mut self, endpoint: &Endpoint) -> String {
        match endpoint {
            Endpoint::Actor(id) => {
                // `ActorRef<Y>`/`spawn::<Y>` proves `Y: Actor` even when the
                // scanner did not see its `impl Actor`.
                self.actors.entry(*id).or_default();
                actor_id(self.index, *id)
            }
            Endpoint::ExternalActor(path) => {
                let id = format!("external_actor:{path}");
                self.extra.entry(id.clone()).or_insert_with(|| {
                    Node::ExternalActor(ExternalActorNode {
                        id: id.clone(),
                        path: path.clone(),
                    })
                });
                id
            }
            Endpoint::Fn {
                target,
                path,
                owner,
            } => {
                let id = format!("fn:{target}:{path}");
                self.extra.entry(id.clone()).or_insert_with(|| {
                    Node::Fn(FnNode {
                        id: id.clone(),
                        target: target.clone(),
                        path: path.clone(),
                        owner: owner.clone(),
                    })
                });
                id
            }
            Endpoint::External => {
                let id = "external".to_string();
                self.extra
                    .entry(id.clone())
                    .or_insert_with(|| Node::External(ExternalNode { id: id.clone() }));
                id
            }
            Endpoint::Handlers(sig) => {
                let message = sig.message.unique_key(self.index);
                let reply = sig.reply.as_ref().map(|r| r.unique_key(self.index));
                let handler = if sig.ask { "AskHandler" } else { "TellHandler" };
                let id = match &reply {
                    Some(reply) => format!("handlers:{handler}:{message}:{reply}"),
                    None => format!("handlers:{handler}:{message}"),
                };
                let entry = self.handlers.entry(id.clone());
                let (known, _) = entry.or_insert_with(|| (sig.clone(), handler.to_string()));
                // The best judgement counts, not the one scanned first.
                if sig.resolution() < known.resolution() {
                    *known = sig.clone();
                }
                id
            }
            Endpoint::Unknown(sender) => {
                let id = format!("unknown:{sender}");
                self.extra.entry(id.clone()).or_insert_with(|| {
                    Node::Unknown(UnknownNode {
                        id: id.clone(),
                        sender: sender.clone(),
                    })
                });
                id
            }
        }
    }

    /// A short name for report entries.
    pub fn endpoint_display(&self, endpoint: &Endpoint) -> String {
        match endpoint {
            Endpoint::Actor(id) => self.index.decl_path(*id),
            Endpoint::ExternalActor(path) => path.clone(),
            Endpoint::Fn { path, .. } => format!("fn {path}"),
            Endpoint::External => "external".to_string(),
            Endpoint::Handlers(sig) => sig.message.label(self.index),
            Endpoint::Unknown(_) => "?".to_string(),
        }
    }

    /// What is known about the actor `id`: one entry for each `cfg`
    /// alternative of its declaration, which share one node. Empty if the type
    /// is not known to be an actor.
    pub fn actor_infos(&self, id: DeclId) -> Vec<&ActorInfo> {
        self.index
            .alternatives(id)
            .iter()
            .filter_map(|id| self.actors.get(id))
            .collect()
    }

    pub fn add_edge(&mut self, from: &Endpoint, to: &Endpoint, data: EdgeData) {
        let edge = Edge {
            kind: data.kind,
            variant: data.variant,
            from: self.endpoint_id(from),
            to: self.endpoint_id(to),
            message: data.message,
            message_label: data.message_label,
            reply: data.reply,
            receiver_resolution: data.receiver_resolution,
            message_resolution: data.message_resolution,
            locations: Vec::new(),
        };
        self.edges.entry(edge).or_default().insert(data.location);
    }
}

pub fn actor_id(index: &Index, id: DeclId) -> String {
    let decl = &index.decls[id];
    format!(
        "actor:{}:{}",
        index.crates[decl.krate].spec.target,
        index.decl_path(id)
    )
}

/// Builds the graph for the loaded crates.
pub fn discover(index: &Index, base: &Path, report: &mut Report) -> Graph {
    let mut builder = Builder {
        index,
        base,
        report,
        actors: BTreeMap::new(),
        deref_impls: HashSet::new(),
        methods: HashMap::new(),
        functions: HashMap::new(),
        extra: BTreeMap::new(),
        handlers: BTreeMap::new(),
        edges: BTreeMap::new(),
    };
    collect_actors(&mut builder);
    holds_edges(&mut builder);
    crate::calls::scan_bodies(&mut builder);
    assemble(builder)
}

fn collect_actors(b: &mut Builder<'_, '_>) {
    let index = b.index;
    for (c, krate) in index.crates.iter().enumerate() {
        for (m, module) in krate.modules.iter().enumerate() {
            for (i, item) in module.items.iter().enumerate() {
                let derived = match item {
                    Item::Struct(s) => derives_actor(index, c, m, &s.attrs),
                    Item::Enum(e) => derives_actor(index, c, m, &e.attrs),
                    _ => None,
                };
                // By item, not by name: `cfg` alternatives share a name.
                if let (Some(certain), Some(id)) = (derived, index.decl_at(c, m, i)) {
                    if certain {
                        b.actors.entry(id).or_default().derive = true;
                    } else {
                        let location =
                            location_of(&module.file, decl_ident_span(index, id), b.base);
                        report_unsure(b, location, "#[derive(Actor)]");
                    }
                }
                if let Item::Impl(imp) = item {
                    let generics = type_params(&imp.generics);
                    let plain = TyCtx {
                        index,
                        krate: c,
                        module: m,
                        generics: &generics,
                        self_ty: None,
                        blocks: &[],
                    };
                    let self_ty = plain.resolve(&imp.self_ty);
                    let cx = TyCtx {
                        self_ty: Some(&self_ty),
                        ..plain
                    };
                    record_deref(b, &cx, imp);
                    record_methods(b, &cx, imp);
                    scan_impl(b, &cx, &module.file, imp);
                }
                if let Item::Macro(i) = item {
                    // The body of a `macro_rules!` declares nothing yet.
                    if i.ident.is_none() {
                        unread_declarations(b, &module.file, &i.mac);
                    }
                }
                if let Item::Fn(f) = item {
                    let key = (c, index.first_module(c, m), f.sig.ident.to_string());
                    b.functions.entry(key).or_default().push(FnDecl {
                        krate: c,
                        module: m,
                        impl_generics: Vec::new(),
                        impl_self_args: Vec::new(),
                        sig: &f.sig,
                    });
                }
            }
        }
    }
}

/// Reports what an item macro would have to be expanded for: a file it
/// includes, and modules, actors and handlers written in its arguments
/// (`cfg_if! { if #[cfg(unix)] { mod unix; } }`).
fn unread_declarations(b: &mut Builder, file: &Path, mac: &syn::Macro) {
    let Some(name) = mac.path.segments.last() else {
        return;
    };
    let mut found = Vec::new();
    if name.ident == "include" {
        found.push((name.ident.span(), "the included file".to_string()));
    }
    declared_in(mac.tokens.clone(), &mut found);
    for (span, what) in found {
        b.report.push(
            Category::Declaration,
            location_of(file, span, b.base),
            None,
            format!("{what} in `{}!` is not read", name.ident),
        );
    }
}

/// `mod x;`, `#[derive(Actor)]`, `#[message_handlers]`, `impl Actor for ..`
/// and `impl Message<..> for ..` anywhere in the tokens.
fn declared_in(tokens: TokenStream, found: &mut Vec<(Span, String)>) {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    let ident = |at: usize| match trees.get(at) {
        Some(TokenTree::Ident(ident)) => Some(ident.to_string()),
        _ => None,
    };
    let punct =
        |at: usize, c| matches!(trees.get(at), Some(TokenTree::Punct(p)) if p.as_char() == c);
    for (i, tree) in trees.iter().enumerate() {
        match tree {
            TokenTree::Group(group) => {
                let attribute = i > 0 && punct(i - 1, '#');
                if attribute && group.delimiter() == Delimiter::Bracket {
                    let text = compact_tokens(&group.stream().to_string());
                    let path = text.split(['(', '=']).next().unwrap_or_default();
                    let derives = path == "derive"
                        && text
                            .split(|c: char| !c.is_alphanumeric() && c != '_')
                            .any(|word| word == "Actor");
                    if derives || path.rsplit("::").next() == Some("message_handlers") {
                        found.push((group.span(), format!("`#[{text}]`")));
                    }
                } else {
                    declared_in(group.stream(), found);
                }
            }
            TokenTree::Ident(word) if word == "mod" && punct(i + 2, ';') => {
                if let Some(name) = ident(i + 1) {
                    found.push((word.span(), format!("`mod {name};`")));
                }
            }
            TokenTree::Ident(word) if word == "impl" => {
                // Up to the body or the end of the statement: an `impl Trait`
                // in a signature is not followed by `for`.
                let header = trees[i + 1..].iter().take_while(|t| match t {
                    TokenTree::Group(g) => g.delimiter() != Delimiter::Brace,
                    TokenTree::Punct(p) => p.as_char() != ';',
                    _ => true,
                });
                let words: Vec<String> = header.map(ToString::to_string).collect();
                let of = words.iter().position(|word| word == "for");
                let role = of.and_then(|of| {
                    let mut before = words[..of].iter();
                    before.find(|word| *word == "Actor" || *word == "Message")
                });
                if let Some(role) = role {
                    found.push((word.span(), format!("`impl {role} for ..`")));
                }
            }
            _ => {}
        }
    }
}

/// `cx` is that of the impl, `Self` included, here and in the next two.
fn record_methods<'a>(b: &mut Builder<'_, 'a>, cx: &TyCtx, imp: &'a ItemImpl) {
    let Some(Ty::Decl {
        id,
        args,
        inferred: false,
    }) = cx.self_ty
    else {
        return;
    };
    for item in &imp.items {
        let ImplItem::Fn(f) = item else { continue };
        if is_cfg_test(&f.attrs) {
            continue;
        }
        b.methods
            .entry((*id, f.sig.ident.to_string()))
            .or_default()
            .push(FnDecl {
                krate: cx.krate,
                module: cx.module,
                impl_generics: cx.generics.to_vec(),
                impl_self_args: args.clone(),
                sig: &f.sig,
            });
    }
}

fn record_deref(b: &mut Builder, cx: &TyCtx, imp: &ItemImpl) {
    let is_deref = imp
        .trait_
        .as_ref()
        .and_then(|(path, _)| path.segments.last())
        .is_some_and(|s| s.ident == "Deref" || s.ident == "DerefMut");
    let Some(Ty::Decl {
        id,
        inferred: false,
        ..
    }) = cx.self_ty
    else {
        return;
    };
    if is_deref {
        b.deref_impls.insert(*id);
    }
}

fn scan_impl(b: &mut Builder, cx: &TyCtx, file: &Path, imp: &ItemImpl) {
    let index = b.index;
    let base = b.base;
    let Some(role) = impl_role(index, cx.krate, cx.module, imp) else {
        return;
    };
    // Not a guess: an edge has no mark for a sender that is one.
    let Some(&Ty::Decl {
        id,
        inferred: false,
        ..
    }) = cx.self_ty
    else {
        b.report.push(
            Category::Declaration,
            location_of(file, imp.impl_token.span, base),
            None,
            format!(
                "cannot resolve the type of this impl: {}",
                compact_tokens(&imp.self_ty.to_token_stream().to_string())
            ),
        );
        return;
    };

    match role {
        ImplRole::Unsure => {
            let what = match &imp.trait_ {
                Some((path, _)) => {
                    let path = compact_tokens(&path.to_token_stream().to_string());
                    format!("impl {path} for ..")
                }
                None => "#[message_handlers]".to_string(),
            };
            report_unsure(b, location_of(file, imp.impl_token.span, base), &what);
        }
        ImplRole::Actor => {
            let args = actor_args(imp)
                .map(|t| (cx.resolve(&t.ty), location_of(file, t.ident.span(), base)));
            b.actors.entry(id).or_default().args.extend(args);
        }
        ImplRole::Message => {
            let path = imp.trait_.as_ref().map(|(path, _)| path);
            let Some(message) = path.and_then(single_type_arg) else {
                return;
            };
            let info = b.actors.entry(id).or_default();
            let message_ty = cx.resolve(message);
            if is_impl_generic(&message_ty, cx.generics) {
                info.open = true;
                return;
            }
            let reply = imp.items.iter().find_map(|item| match item {
                ImplItem::Type(t) if t.ident == "Reply" => Some(cx.resolve(&t.ty)),
                _ => None,
            });
            info.handle(
                index,
                message_ty,
                reply,
                cfg_predicates(&imp.attrs),
                location_of(file, imp.impl_token.span, base),
            );
        }
        ImplRole::MessageHandlers => {
            b.actors.entry(id).or_default();
            for item in &imp.items {
                let ImplItem::Fn(f) = item else { continue };
                // The derive macro matches `is_ident("handler")` exactly
                // (rsactor-derive/src/lib.rs:456): `#[rsactor::handler]` is not
                // a handler there, so it is not one here either.
                if !f.attrs.iter().any(|a| a.path().is_ident("handler")) || is_cfg_test(&f.attrs) {
                    continue;
                }
                let location = location_of(file, f.sig.ident.span(), base);
                if f.sig.inputs.len() != 3 {
                    b.report.push(
                        Category::Declaration,
                        location,
                        None,
                        format!(
                            "handler `{}` has {} parameters; the derive macro requires 3",
                            f.sig.ident,
                            f.sig.inputs.len()
                        ),
                    );
                    continue;
                }
                let FnArg::Typed(message) = &f.sig.inputs[1] else {
                    continue;
                };
                let message_ty = cx.resolve(&message.ty);
                let info = b.actors.entry(id).or_default();
                if is_impl_generic(&message_ty, cx.generics) {
                    info.open = true;
                    continue;
                }
                let reply = match &f.sig.output {
                    ReturnType::Default => None,
                    ReturnType::Type(_, ty) => Some(cx.resolve(ty)),
                };
                // The impl's `cfg` applies to every handler in it.
                let mut cfg = cfg_predicates(&imp.attrs);
                cfg.extend(cfg_predicates(&f.attrs));
                info.handle(index, message_ty, reply, cfg, location);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImplRole {
    Actor,
    Message,
    MessageHandlers,
    /// Written like one of these, but the name may be another crate's.
    Unsure,
}

/// Which rsactor item an impl is about. A trait or attribute merely named
/// `Actor`/`Message` from another crate must not turn a type into an actor.
pub fn impl_role(index: &Index, krate: usize, module: ModId, imp: &ItemImpl) -> Option<ImplRole> {
    let named = |path, ns, name: &str, role| {
        let (found, certain) = rsactor_name(index, krate, module, path, ns)?;
        (found == name).then_some(if certain { role } else { ImplRole::Unsure })
    };
    match &imp.trait_ {
        Some((path, _)) => named(path, Namespace::Type, "Actor", ImplRole::Actor).or_else(|| {
            // Without an argument it is another crate's `Message`.
            single_type_arg(path)?;
            named(path, Namespace::Type, "Message", ImplRole::Message)
        }),
        // An attribute macro shares its name with a module without conflict,
        // so it is not looked up as a type.
        None => imp.attrs.iter().find_map(|attr| {
            let role = ImplRole::MessageHandlers;
            named(attr.path(), Namespace::Value, "message_handlers", role)
        }),
    }
}

/// `what` is written like an rsactor item but not known to be one: other actor
/// frameworks have an `Actor` and a `Message` too.
fn report_unsure(b: &mut Builder, location: Location, what: &str) {
    let detail =
        format!("`{what}` is not read: the name may come from a crate that is not scanned");
    b.report.push(Category::Declaration, location, None, detail);
}

/// `type Args = ..;` of an `impl Actor`; several are `cfg` alternatives.
pub fn actor_args(imp: &ItemImpl) -> impl Iterator<Item = &syn::ImplItemType> {
    imp.items.iter().filter_map(|item| match item {
        ImplItem::Type(t) if t.ident == "Args" && !is_cfg_test(&t.attrs) => Some(t),
        _ => None,
    })
}

/// Holds edges from actor fields and `type Args`.
fn holds_edges(b: &mut Builder) {
    let index = b.index;
    let ids: BTreeSet<DeclId> = b
        .actors
        .keys()
        .flat_map(|&id| index.alternatives(id).iter().copied())
        .collect();
    for id in ids {
        let decl = &index.decls[id];
        let file = index.crates[decl.krate].modules[decl.module].file.clone();
        let self_ty = Ty::Decl {
            id,
            args: decl.generics.iter().cloned().map(Ty::Generic).collect(),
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
        let mut types: Vec<(Ty, Location)> = Vec::new();
        let mut push_fields = |fields: &syn::Fields| {
            for field in fields.iter().filter(|f| !is_cfg_test(&f.attrs)) {
                let span = field
                    .ident
                    .as_ref()
                    .map(|i| i.span())
                    .unwrap_or_else(|| syn::spanned::Spanned::span(&field.ty));
                types.push((cx.resolve(&field.ty), location_of(&file, span, b.base)));
            }
        };
        match index.decl_item(id) {
            Item::Struct(s) => push_fields(&s.fields),
            Item::Enum(e) => e
                .variants
                .iter()
                .filter(|v| !is_cfg_test(&v.attrs))
                .for_each(|v| push_fields(&v.fields)),
            _ => {}
        }
        if let Some(info) = b.actors.get(&id) {
            types.extend(info.args.iter().cloned());
        }

        let from = Endpoint::Actor(id);
        for (ty, location) in types {
            let mut found = Vec::new();
            held_refs(index, &ty, &mut found);
            for held in found {
                match held {
                    Held::Endpoint(to, resolution) => b.add_edge(
                        &from,
                        &to,
                        EdgeData::structural(EdgeKind::Holds, None, resolution, location.clone()),
                    ),
                    Held::Unsupported(what) => b.report.push(
                        Category::Declaration,
                        location.clone(),
                        None,
                        format!("holds {what}; the referenced actor cannot be determined"),
                    ),
                }
            }
        }
    }
}

enum Held {
    Endpoint(Endpoint, Resolution),
    /// `ActorRef<T>` with a generic or unresolved `T`, a handler of a generic
    /// message, or a type that may be an alias of one of them.
    Unsupported(String),
}

/// Actor references and type-erased handlers anywhere inside a type.
fn held_refs(index: &Index, ty: &Ty, out: &mut Vec<Held>) {
    let recurse = |items: &[Ty], out: &mut Vec<Held>| {
        items.iter().for_each(|a| held_refs(index, a, out));
    };
    match ty {
        Ty::Rsactor { name, args } => match name.as_str() {
            "ActorRef" | "ActorWeak" => match args.first() {
                Some(target @ Ty::Decl { id, .. }) => {
                    out.push(Held::Endpoint(Endpoint::Actor(*id), target.resolution()))
                }
                Some(Ty::External { path, inferred, .. }) => out.push(Held::Endpoint(
                    Endpoint::ExternalActor(path.clone()),
                    name_resolution(*inferred),
                )),
                Some(other) => {
                    out.push(Held::Unsupported(format!("{name}<{}>", other.label(index))))
                }
                None => {}
            },
            "TellHandler" | "WeakTellHandler" | "AskHandler" | "WeakAskHandler" => {
                if ty.has_generic() {
                    out.push(Held::Unsupported(ty.label(index)));
                } else if let Some(sig) = handler_sig(name, args) {
                    let resolution = sig.resolution();
                    out.push(Held::Endpoint(Endpoint::Handlers(sig), resolution));
                }
            }
            _ => recurse(args, out),
        },
        Ty::External {
            args,
            unseen: Some(_),
            ..
        }
        | Ty::Unknown { args, .. } => {
            let before = out.len();
            recurse(args, out);
            if out.len() == before && may_be_alias(ty) {
                out.push(Held::Unsupported(format!(
                    "`{}`, which is not resolved",
                    ty.label(index)
                )));
            }
        }
        Ty::Decl { args, .. } | Ty::Std { args, .. } | Ty::External { args, .. } => {
            recurse(args, out)
        }
        Ty::Ref(inner) | Ty::Slice(inner) | Ty::Iter(inner) | Ty::Future(inner) => {
            held_refs(index, inner, out)
        }
        Ty::Tuple(items) | Ty::Dyn(items) | Ty::ImplTrait(items) => recurse(items, out),
        Ty::Generic(_) | Ty::Written(_) => {}
    }
}

/// Whether the name of an unresolved type may stand for an actor reference.
/// `fn(u32)` and the like are written out, and a const argument
/// (`ArrayVec<u8, MAX>`) looks like a type to syn.
fn may_be_alias(ty: &Ty) -> bool {
    match ty {
        Ty::Unknown { text, .. } => {
            text.contains(|c: char| c.is_lowercase())
                && syn::parse_str::<syn::TypePath>(text).is_ok()
        }
        Ty::External { unseen, .. } => unseen.is_some(),
        _ => false,
    }
}

pub fn handler_sig(name: &str, args: &[Ty]) -> Option<HandlerSig> {
    let ask = name.contains("Ask");
    let message = args.first()?.clone();
    let reply = if ask { args.get(1).cloned() } else { None };
    Some(HandlerSig {
        ask,
        message,
        reply,
    })
}

fn assemble(b: Builder) -> Graph {
    let index = b.index;
    let mut graph = Graph::default();
    let may_be_outside = b.actors.values().any(|a| a.open)
        || b.extra
            .values()
            .any(|n| matches!(n, Node::ExternalActor(_)));

    let mut actor_nodes: BTreeMap<String, ActorNode> = BTreeMap::new();
    let mut listed = HashSet::new();
    for (id, info) in &b.actors {
        // `cfg` alternatives of one type are one node.
        let actor = actor_id(index, *id);
        let node = actor_nodes.entry(actor.clone());
        let node = node.or_insert_with_key(|node_id| {
            let decl = &index.decls[*id];
            let krate = &index.crates[decl.krate];
            let file = &krate.modules[decl.module].file;
            let path = index.decl_path(*id);
            let display = if decl.generics.is_empty() {
                path.clone()
            } else {
                format!("{path}<{}>", decl.generics.join(", "))
            };
            ActorNode {
                id: node_id.clone(),
                target: krate.spec.target.clone(),
                path,
                display,
                open: false,
                messages: Vec::new(),
                location: location_of(file, decl_ident_span(index, *id), b.base),
            }
        });
        node.open |= info.open;
        for (message, (ty, reply)) in info.messages.iter().zip(&info.signatures) {
            // Usually both handle it; a second location is no second entry.
            // Types that are not resolved may differ under one name.
            let types = (
                ty.unique_key(index),
                reply.as_ref().map(|r| r.unique_key(index)),
            );
            if message.resolution == Resolution::Unresolved
                || listed.insert((actor.clone(), types, message.cfg.clone()))
            {
                node.messages.push(message.clone());
            }
        }
    }

    for (id, (sig, handler)) in &b.handlers {
        // `AskHandler<M, ()>` matches a handler whose reply is `()`.
        let unit = Ty::Tuple(Vec::new());
        let reply = sig.reply.as_ref().unwrap_or(&unit);
        let mut found: Vec<(String, Compared)> = Vec::new();
        for (actor, info) in &b.actors {
            let handles = info.signatures.iter().map(|(message, replied)| {
                let replied = replied.as_ref().unwrap_or(&unit);
                let message = message.compare(&sig.message, index);
                if sig.ask {
                    message.max(replied.compare(reply, index))
                } else {
                    message
                }
            });
            let Some(best) = handles.min().filter(|best| *best != Compared::Different) else {
                continue;
            };
            // `cfg` alternatives of one type are one candidate.
            let actor = actor_id(index, *actor);
            match found.iter_mut().find(|(known, _)| *known == actor) {
                Some((_, known)) => *known = best.min(*known),
                None => found.push((actor, best)),
            }
        }
        let unclear = found.iter().filter(|(_, best)| *best != Compared::Same);
        let inferred_candidates = unclear.map(|(actor, _)| actor.clone()).collect();
        graph.nodes.push(Node::Handlers(HandlersNode {
            id: id.clone(),
            handler: handler.clone(),
            message: sig.message.full_key(index),
            message_label: sig.message.label(index),
            reply: sig.reply.as_ref().map(|r| r.full_key(index)),
            reply_label: sig.reply.as_ref().map(|r| r.label(index)),
            resolution: sig.resolution(),
            candidates: found.into_iter().map(|(actor, _)| actor).collect(),
            inferred_candidates,
            may_be_outside,
        }));
    }

    for mut actor in actor_nodes.into_values() {
        actor.messages.sort();
        graph.nodes.push(Node::Actor(actor));
    }
    graph.nodes.extend(b.extra.into_values());
    for (edge, locations) in b.edges {
        let locations = locations.into_iter().collect();
        graph.edges.push(Edge { locations, ..edge });
    }
    graph
}

/// `()`, also as [`Ty::into_inferred`] gives it.
pub fn is_unit(ty: &Ty) -> bool {
    match ty {
        Ty::Tuple(items) => items.is_empty(),
        Ty::External { path, .. } => path == "()",
        _ => false,
    }
}

/// What the handlers of an actor say about one message.
pub struct Handling<'s> {
    /// The replies of those that take it. Empty if none is known to.
    pub replies: Vec<&'s Option<Ty>>,
    /// The type another handler takes [is not known](Ty::is_nameless). It may
    /// be this message, but is no evidence for it.
    pub untold: bool,
}

impl ActorInfo {
    /// The handlers that may take `message`. An actor has one handler for a
    /// type, so one that is known to take it rules out those that only may. One
    /// under a `cfg` does not: the others may stand in for it without the `cfg`.
    /// The type arguments of a generic actor are not compared, so a handler of
    /// `Worker<Fast>` also counts for a `Worker<Slow>`.
    pub fn handling(&self, message: &Ty, index: &Index) -> Handling<'_> {
        let mut certain = false;
        let mut untold = false;
        let mut found = Vec::new();
        for ((handled, reply), entry) in self.signatures.iter().zip(&self.messages) {
            let compared = handled.compare(message, index);
            if compared == Compared::Different {
                continue;
            }
            if handled.is_nameless() {
                untold = true;
                continue;
            }
            certain |= compared == Compared::Same && entry.cfg.is_empty();
            found.push((compared, reply));
        }
        found.retain(|(compared, _)| !certain || *compared == Compared::Same);
        Handling {
            replies: found.into_iter().map(|(_, reply)| reply).collect(),
            untold,
        }
    }

    fn handle(
        &mut self,
        index: &Index,
        message: Ty,
        reply: Option<Ty>,
        cfg: Vec<String>,
        location: Location,
    ) {
        let reply = reply.filter(|r| !is_unit(r));
        self.messages.push(HandledMessage {
            key: message.full_key(index),
            label: message.label(index),
            reply: reply.as_ref().map(|r| r.label(index)),
            reply_key: reply.as_ref().map(|r| r.full_key(index)),
            resolution: message.resolution(),
            cfg,
            location,
        });
        self.signatures.push((message, reply));
    }
}

/// The message type is the impl's own type parameter, so the handled set has
/// no bound: the actor is marked `open`.
fn is_impl_generic(ty: &Ty, impl_generics: &[String]) -> bool {
    matches!(ty, Ty::Generic(name) if impl_generics.contains(name))
}

fn single_type_arg(path: &syn::Path) -> Option<&syn::Type> {
    let syn::PathArguments::AngleBracketed(angle) = &path.segments.last()?.arguments else {
        return None;
    };
    let mut types = angle.args.iter().filter_map(|arg| match arg {
        syn::GenericArgument::Type(ty) => Some(ty),
        _ => None,
    });
    let first = types.next()?;
    types.next().is_none().then_some(first)
}

/// Whether the attributes have a `derive(Actor)`, and whether it is certain to
/// be rsactor's.
fn derives_actor(index: &Index, krate: usize, module: ModId, attrs: &[Attribute]) -> Option<bool> {
    let derives = attrs.iter().filter(|attr| attr.path().is_ident("derive"));
    derives
        .filter_map(|attr| {
            attr.parse_args_with(Punctuated::<syn::Path, Token![,]>::parse_terminated)
                .ok()
        })
        .flatten()
        .filter_map(|path| rsactor_name(index, krate, module, &path, Namespace::Type))
        .find_map(|(name, certain)| (name == "Actor").then_some(certain))
}

/// The rsactor item a path may name, whatever the source calls it, and whether
/// that is certain. A name that does not resolve is taken for rsactor's as it
/// is written: rsactor names usually arrive through `use rsactor::..`, which
/// resolves; refusing unresolved ones would drop actors behind an import form
/// the resolver does not follow. It is not certain if a glob of a crate that is
/// not scanned may supply the name. `None` for a name that resolves to anything
/// else (a local trait, another crate).
fn rsactor_name(
    index: &Index,
    krate: usize,
    module: ModId,
    path: &syn::Path,
    ns: Namespace,
) -> Option<(String, bool)> {
    let segments: Vec<String> = path.segments.iter().map(|s| s.ident.to_string()).collect();
    let written = segments.last()?;
    let leading_colon = path.leading_colon.is_some();
    let resolved = index.resolve_segments_scoped(krate, module, &segments, leading_colon, ns, &[]);
    let Some(resolved) = resolved else {
        return Some((written.clone(), !index.glob_reaches_outside(krate, module)));
    };
    let all = resolved.res.candidates().iter();
    all.filter_map(|res| match res {
        Res::Rsactor(name) => Some((name.clone(), true)),
        Res::Unseen { guess, .. } => Some((written.clone(), *guess)),
        _ => None,
    })
    .max_by_key(|(_, certain)| *certain)
}

fn cfg_predicates(attrs: &[Attribute]) -> Vec<String> {
    attrs
        .iter()
        .filter(|attr| attr.path().is_ident("cfg"))
        .filter_map(|attr| match &attr.meta {
            Meta::List(list) => Some(format!("cfg({})", compact_tokens(&list.tokens.to_string()))),
            _ => None,
        })
        .collect()
}

fn decl_ident_span(index: &Index, id: DeclId) -> proc_macro2::Span {
    match index.decl_item(id) {
        Item::Struct(i) => i.ident.span(),
        Item::Enum(i) => i.ident.span(),
        Item::Union(i) => i.ident.span(),
        Item::Trait(i) => i.ident.span(),
        Item::Type(i) => i.ident.span(),
        _ => proc_macro2::Span::call_site(),
    }
}
