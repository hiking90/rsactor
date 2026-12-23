// Copyright 2022 Jeff Kim <hiking90@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Resolved type representation and the message key rules.

use quote::ToTokens;
use syn::{GenericArgument, Item, PathArguments, Type, TypeParamBound};

use crate::crate_tree::{compact_tokens, ModId};
use crate::model::Resolution;
use crate::resolve::{last_segment, DeclId, DeclKind, Import, Index, Res};

/// A `syn::Type` with every path resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ty {
    Decl {
        id: DeclId,
        args: Vec<Ty>,
        inferred: bool,
    },
    Rsactor {
        name: String,
        args: Vec<Ty>,
    },
    Std {
        path: String,
        args: Vec<Ty>,
    },
    External {
        path: String,
        args: Vec<Ty>,
        /// A module of this scanned crate has the name, but no declaration of
        /// it is visible ([`Res::Unseen`]): it may be an alias of anything.
        unseen: Option<usize>,
        /// See [`Ty::into_inferred`].
        inferred: bool,
    },
    /// A generic parameter in scope (impl or fn generics), or a type that
    /// depends on one: `S::Next`.
    Generic(String),
    /// An argument that is not a type, as written: a constant, or what a trait
    /// is told about its own types (`Item=u32`). Only ever inside the
    /// arguments of another type.
    Written(String),
    Ref(Box<Ty>),
    Tuple(Vec<Ty>),
    Slice(Box<Ty>),
    Dyn(Vec<Ty>),
    ImplTrait(Vec<Ty>),
    /// An iterator yielding the inner type. Never written in source; the
    /// type environment produces it for `iter()`, `values()` and friends.
    Iter(Box<Ty>),
    /// What calling an `async fn` gives, by its output. Never written in
    /// source either.
    Future(Box<Ty>),
    /// Could not be resolved; holds the type as written (compacted) and its
    /// type arguments. `_` is a type nothing states.
    Unknown {
        text: String,
        args: Vec<Ty>,
        /// Nothing in scope declares the path, so a macro or a glob that is not
        /// read does, and its last segment is the name of the type. If not set,
        /// the text says nothing about the type: `Self::Msg`, or a name that
        /// stands for another type under each `cfg`.
        named: bool,
    },
}

/// Where a type is written.
pub struct TyCtx<'i, 'a> {
    pub index: &'i Index<'a>,
    pub krate: usize,
    pub module: ModId,
    /// Generic type parameters in scope.
    pub generics: &'i [String],
    /// What `Self` stands for, if anything.
    pub self_ty: Option<&'i Ty>,
    /// `use` declarations of the enclosing function body's blocks,
    /// innermost last. Empty outside function bodies.
    pub blocks: &'i [Vec<Import>],
}

impl TyCtx<'_, '_> {
    pub fn resolve(&self, ty: &Type) -> Ty {
        match ty {
            Type::Path(tp) => match &tp.qself {
                None => self.resolve_type_path(&tp.path, ty),
                // `<S as Stage>::Next`
                Some(qself) if self.resolve(&qself.ty).has_generic() => Ty::Generic(written(ty)),
                Some(_) => unread(ty),
            },
            Type::Reference(r) => Ty::Ref(Box::new(self.resolve(&r.elem))),
            Type::Tuple(t) => Ty::Tuple(t.elems.iter().map(|e| self.resolve(e)).collect()),
            Type::Slice(s) => Ty::Slice(Box::new(self.resolve(&s.elem))),
            Type::Array(a) => Ty::Slice(Box::new(self.resolve(&a.elem))),
            Type::Paren(p) => self.resolve(&p.elem),
            Type::Group(g) => self.resolve(&g.elem),
            Type::TraitObject(t) => Ty::Dyn(self.bounds(t.bounds.iter())),
            Type::ImplTrait(t) => Ty::ImplTrait(self.bounds(t.bounds.iter())),
            other => unread(other),
        }
    }

    fn resolve_type_path(&self, path: &syn::Path, whole: &Type) -> Ty {
        if path.leading_colon.is_none() {
            let first = path.segments[0].ident.to_string();
            if first == "Self" && path.segments.len() == 1 {
                if let Some(self_ty) = self.self_ty {
                    return self_ty.clone();
                }
            }
            // `S`, or `S::Next`, which is no more known than `S` is.
            if self.generics.contains(&first) {
                return Ty::Generic(written(whole));
            }
        }
        let resolved = self
            .index
            .resolve_path_scoped(self.krate, self.module, path, self.blocks);
        // syn reads a constant (`ArrayVec<u8, MAX>`) as a type too.
        let named = resolved.is_none()
            && path.segments[0].ident != "Self"
            && path.segments.last().is_some_and(|last| {
                let name = last.ident.to_string();
                name.contains(|c: char| c.is_lowercase())
            });
        let known = resolved.and_then(|resolved| {
            let candidates = resolved.res.candidates().iter();
            let types: Option<Vec<Ty>> = candidates.map(|res| self.named_type(res, path)).collect();
            let ty = agree(types?, self.index)?;
            Some(if resolved.inferred {
                ty.into_inferred()
            } else {
                ty
            })
        });
        known.unwrap_or_else(|| Ty::Unknown {
            text: written(whole),
            args: self.last_args(path, &[]),
            named,
        })
    }

    /// The type `path` is if it stands for `res`.
    fn named_type(&self, res: &Res, path: &syn::Path) -> Option<Ty> {
        Some(match res {
            Res::Decl(id) => {
                let decl = &self.index.decls[*id];
                let args = self.last_args(path, &decl.const_params);
                if decl.kind == DeclKind::TypeAlias {
                    return self.expand_alias(*id, &args);
                }
                Ty::Decl {
                    id: *id,
                    args,
                    inferred: false,
                }
            }
            // `type Result<T> = std::result::Result<T, Error>` in rsactor.
            Res::Rsactor(name) if name == "Result" => {
                let mut args = self.last_args(path, &[]);
                args.push(Ty::Rsactor {
                    name: "Error".to_string(),
                    args: Vec::new(),
                });
                Ty::Std {
                    path: "std::result::Result".to_string(),
                    args,
                }
            }
            Res::Rsactor(name) => Ty::Rsactor {
                name: name.clone(),
                args: self.last_args(path, &[]),
            },
            Res::Std(std) => Ty::Std {
                path: std.clone(),
                args: self.last_args(path, &[]),
            },
            Res::External(full) => Ty::External {
                path: full.clone(),
                args: self.last_args(path, &[]),
                unseen: None,
                inferred: false,
            },
            Res::Unseen {
                krate, path: full, ..
            } => Ty::External {
                path: full.clone(),
                args: self.last_args(path, &[]),
                unseen: Some(*krate),
                inferred: false,
            },
            Res::Module(..)
            | Res::Variant(..)
            | Res::Value(..)
            | Res::NotFollowed
            | Res::Ambiguous(_) => return None,
        })
    }

    /// `type Result<T> = std::result::Result<T, Error>` used as `Result<X>`:
    /// the declared target with the alias parameters replaced. The target is
    /// written in the declaration, so this needs no inference. `None` if the
    /// `cfg` alternatives of the alias do not agree, or if they or a
    /// last-segment fallback lead back to it.
    fn expand_alias(&self, id: DeclId, args: &[Ty]) -> Option<Ty> {
        let expanding = &self.index.expanding;
        if expanding.borrow().contains(&id) {
            return None;
        }
        expanding.borrow_mut().push(id);
        let ids = self.index.seen_from(id, self.krate, self.module);
        let targets = ids.iter().filter_map(|&id| {
            let Item::Type(alias) = self.index.decl_item(id) else {
                return None;
            };
            let decl = &self.index.decls[id];
            let cx = TyCtx {
                index: self.index,
                krate: decl.krate,
                module: decl.module,
                generics: &decl.generics,
                self_ty: None,
                blocks: &[],
            };
            Some(cx.resolve(&alias.ty).instantiate(&decl.generics, args))
        });
        let targets = targets.collect();
        expanding.borrow_mut().pop();
        agree(targets, self.index)
    }

    /// The type arguments of the last segment.
    fn last_args(&self, path: &syn::Path, const_params: &[usize]) -> Vec<Ty> {
        path.segments
            .last()
            .map(|last| self.generic_args(&last.arguments, const_params))
            .unwrap_or_default()
    }

    /// Type arguments, in the order of the declaration's type parameters.
    /// syn reads a const argument that is a lone name (`Pool<N, Router>`) as a
    /// type, so the positions in `const_params` are left out.
    fn generic_args(&self, arguments: &PathArguments, const_params: &[usize]) -> Vec<Ty> {
        match arguments {
            PathArguments::AngleBracketed(angle) => angle
                .args
                .iter()
                .filter(|arg| !matches!(arg, GenericArgument::Lifetime(_)))
                .enumerate()
                .filter(|(position, _)| !const_params.contains(position))
                .map(|(_, arg)| match arg {
                    GenericArgument::Type(ty) => self.resolve(ty),
                    other => Ty::Written(compact_tokens(&other.to_token_stream().to_string())),
                })
                .collect(),
            // `FnOnce(u32) -> String`: keep the written form so different
            // signatures keep different keys.
            PathArguments::Parenthesized(p) => vec![unread(p)],
            PathArguments::None => Vec::new(),
        }
    }

    fn bounds<'b>(&self, bounds: impl Iterator<Item = &'b TypeParamBound>) -> Vec<Ty> {
        bounds
            .filter_map(|bound| match bound {
                TypeParamBound::Trait(t) => {
                    let ty = Type::Path(syn::TypePath {
                        attrs: Vec::new(),
                        qself: None,
                        path: t.path.clone(),
                    });
                    Some(self.resolve(&ty))
                }
                _ => None,
            })
            .collect()
    }
}

/// The judgement of a type name alone, without its arguments.
pub fn name_resolution(inferred: bool) -> Resolution {
    if inferred {
        Resolution::Inferred
    } else {
        Resolution::Exact
    }
}

/// A type kept only as it is written.
fn unread(ty: &impl ToTokens) -> Ty {
    Ty::Unknown {
        text: written(ty),
        args: Vec::new(),
        named: false,
    }
}

/// The one type that several `cfg` alternatives state, or none unless they are
/// known to state the same. What is stated in the same way each time is, even
/// if a part of it is not known.
pub fn agree(types: Vec<Ty>, index: &Index) -> Option<Ty> {
    let mut types = types.into_iter();
    let first = types.next()?;
    types
        .all(|ty| ty == first || ty.compare(&first, index) == Compared::Same)
        .then_some(first)
}

fn written(ty: &impl ToTokens) -> String {
    compact_tokens(&ty.to_token_stream().to_string())
}

/// What [`Ty::compare`] finds out about two types. The greater of two results
/// is the weaker claim to being one type, so the greatest one among the parts
/// is that of the whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Compared {
    Same,
    /// It cannot be told. That is no reason to leave a possible receiver out,
    /// and none to call it certain.
    Unclear,
    Different,
}

/// What is known about where a named type is declared.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Home {
    /// The declaration was read.
    Read(DeclId),
    Std,
    Rsactor,
    /// A crate that is not scanned.
    Outside,
    /// A module of this crate that shows no declaration of the name.
    Unseen(usize),
    /// Nothing: the name was guessed, or nothing in scope declares it.
    Nowhere,
}

/// A type that has a name.
struct Named<'t> {
    home: Home,
    path: &'t str,
    args: &'t [Ty],
    /// `args` has every argument.
    complete: bool,
}

impl Named<'_> {
    /// [`Ty::compare`] for the names alone.
    fn compare_name(&self, other: &Named, index: &Index) -> Compared {
        use Home::{Nowhere, Outside, Read, Rsactor, Std, Unseen};
        if last_segment(self.path) != last_segment(other.path) {
            return Compared::Different;
        }
        let in_a_bin = |krate: usize| !index.crates[krate].spec.target.starts_with("lib:");
        match (self.home, other.home) {
            (Read(a), Read(b)) if index.alternatives(a).contains(&b) => Compared::Same,
            (Read(_), Read(_) | Std | Rsactor | Outside)
            | (Std | Rsactor | Outside, Read(_))
            | (Std, Rsactor)
            | (Rsactor, Std) => Compared::Different,
            (Unseen(a), Unseen(b)) if a != b && in_a_bin(a) && in_a_bin(b) => Compared::Different,
            (a, b) if a == b && a != Nowhere && self.path == other.path => Compared::Same,
            // `std::time::Duration` and `tokio::time::Duration`.
            _ => Compared::Unclear,
        }
    }
}

/// How [`Ty::render`] writes a path.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Paths {
    Last,
    Full,
    /// The full one, with the target in front of it if another target has the
    /// same crate name.
    Unique,
}

impl Ty {
    /// Full paths with every generic argument kept: `Saved<user::Model>` is a
    /// different message from `Saved<order::Model>`. It is what the output names
    /// a type by, and shows only the arguments that are known. [`Ty::compare`]
    /// decides whether two types are the same.
    pub fn full_key(&self, index: &Index) -> String {
        self.render(index, Paths::Full)
    }

    /// [`Ty::full_key`], but types of a lib and a bin with one path are two.
    pub fn unique_key(&self, index: &Index) -> String {
        self.render(index, Paths::Unique)
    }

    /// Whether two types are the same one.
    ///
    /// They are the same if they are one declaration, `cfg` alternatives of it
    /// included, or have one full path into std, rsactor, a crate that is not
    /// scanned or a module that does not show the declaration, and all their
    /// arguments are the same. That one path into a crate that is not scanned is
    /// one type is assumed: two packages may give one name to different crates,
    /// or to different versions of one. Without a name, two types are the same
    /// if they are built alike from the same types.
    ///
    /// They are known to be different if
    /// - one is a tuple, a reference, a slice, a trait object or a name, and the
    ///   other is another one of these;
    /// - their names differ in the last segment. This is assumed, not known,
    ///   for a name whose declaration is not read: it is not taken for an alias
    ///   of another name;
    /// - the declaration of one was read, and the other is another declaration
    ///   that was read or a path into std, rsactor or a crate that is not
    ///   scanned. A lib and a bin of one package may have two types with one
    ///   path;
    /// - one is of std and the other of rsactor;
    /// - they are in modules of two bins. Neither can name what the other has;
    /// - any of their arguments are different.
    ///
    /// In every other case it cannot be told: a part of one is a generic
    /// parameter, is left out or could not be determined, was
    /// [inferred](Ty::into_inferred), or has a name that another crate or a
    /// macro may re-export. Constants, array lengths, `Item = T` and the
    /// signature of an `FnOnce(..)` are not compared, so a type with one of
    /// them is never known to be the same.
    pub fn compare(&self, other: &Ty, index: &Index) -> Compared {
        use Compared::{Different, Same, Unclear};
        let all = |a: &[Ty], b: &[Ty]| {
            let parts = a.iter().zip(b).map(|(a, b)| a.compare(b, index));
            parts.max().unwrap_or(Same)
        };
        // The bounds of a trait object have no order.
        let has_all = |a: &[Ty], b: &[Ty]| {
            let one_of = |wanted: &Ty| b.iter().map(|b| wanted.compare(b, index)).min();
            let bounds = a.iter().map(|a| one_of(a).unwrap_or(Different));
            bounds.max().unwrap_or(Same)
        };
        match (self, other) {
            (Ty::Iter(a), Ty::Iter(b))
            | (Ty::Future(a), Ty::Future(b))
            | (Ty::Slice(a), Ty::Slice(b)) => a.compare(b, index).max(Unclear),
            (Ty::Ref(a), Ty::Ref(b)) => a.compare(b, index),
            (Ty::Tuple(a), Ty::Tuple(b)) if a.len() == b.len() => all(a, b),
            (Ty::Dyn(a), Ty::Dyn(b)) => has_all(a, b).max(has_all(b, a)),
            // `rsactor::BoxFuture<T>` is an alias of a `Pin`, which does not
            // show the `T`.
            (Ty::Rsactor { name, .. }, Ty::Std { path, .. })
            | (Ty::Std { path, .. }, Ty::Rsactor { name, .. })
                if name == "BoxFuture" && path == "std::pin::Pin" =>
            {
                Unclear
            }
            _ if self.says_nothing() || other.says_nothing() => Unclear,
            _ => {
                let (Some(a), Some(b)) = (self.named(index), other.named(index)) else {
                    return Different;
                };
                let args = if a.args.len() == b.args.len() {
                    all(a.args, b.args)
                } else {
                    Unclear
                };
                let complete = a.complete && b.complete;
                let shown = if complete { Same } else { Unclear };
                a.compare_name(&b, index).max(args).max(shown)
            }
        }
    }

    /// Whether it may be any type, whatever the other one is.
    fn says_nothing(&self) -> bool {
        matches!(
            self,
            Ty::Generic(_)
                | Ty::Written(_)
                | Ty::ImplTrait(_)
                | Ty::Iter(_)
                | Ty::Future(_)
                | Ty::Unknown { named: false, .. }
        )
    }

    /// Whether so little is known of the type that [`Compared::Unclear`] is no
    /// hint that it is the other one: nothing at all, or no more than the
    /// container it is in (`Arc<Self::Msg>`, `Arc<S::Input>`). `Vec<T>` does
    /// stand for every `Vec`.
    pub fn is_nameless(&self) -> bool {
        let inside = |ty: &Ty| match ty {
            Ty::Generic(text) => text.contains("::"),
            _ => ty.is_nameless(),
        };
        match self {
            Ty::Std { args, .. } | Ty::Tuple(args) => args.iter().any(inside),
            Ty::Ref(inner) | Ty::Slice(inner) => inside(inner),
            _ => self.says_nothing(),
        }
    }

    fn named<'t>(&'t self, index: &'t Index) -> Option<Named<'t>> {
        let of = |home, path, args| Named {
            home,
            path,
            args,
            complete: true,
        };
        Some(match self {
            Ty::Decl { id, args, inferred } => {
                let decl = &index.decls[*id];
                let home = if *inferred {
                    Home::Nowhere
                } else {
                    Home::Read(*id)
                };
                Named {
                    home,
                    path: &decl.name,
                    args,
                    // `Saved(m)` does not show them.
                    complete: args.len() == decl.generics.len() && decl.const_params.is_empty(),
                }
            }
            Ty::Rsactor { name, args } => of(Home::Rsactor, name, args),
            Ty::Std { path, args } => of(Home::Std, path, args),
            // What `into_inferred` makes an [`Ty::External`] of.
            Ty::Tuple(items) if items.is_empty() => of(Home::Std, "()", items),
            Ty::External {
                path,
                args,
                unseen,
                inferred,
            } => {
                let home = match unseen {
                    _ if *inferred => Home::Nowhere,
                    Some(krate) => Home::Unseen(*krate),
                    None => Home::Outside,
                };
                of(home, path, args)
            }
            Ty::Unknown {
                text,
                args,
                named: true,
            } => of(Home::Nowhere, text.split('<').next().unwrap_or(text), args),
            _ => return None,
        })
    }

    /// Short form for labels: last path segments, arguments kept.
    pub fn label(&self, index: &Index) -> String {
        self.render(index, Paths::Last)
    }

    /// Strips references and the smart pointers method calls see through
    /// (auto-deref): `&T`, `Box<T>`, `Arc<T>`, `Rc<T>`.
    pub fn auto_deref(&self) -> &Ty {
        match self {
            Ty::Ref(inner) => inner.auto_deref(),
            Ty::Std { path, args }
                if args.len() == 1
                    && matches!(
                        path.as_str(),
                        "std::boxed::Box" | "std::sync::Arc" | "std::rc::Rc"
                    ) =>
            {
                args[0].auto_deref()
            }
            other => other,
        }
    }

    /// `Ty::Rsactor` with the given name, after auto-deref.
    pub fn rsactor(&self, wanted: &str) -> Option<&[Ty]> {
        match self.auto_deref() {
            Ty::Rsactor { name, args } if name == wanted => Some(args),
            _ => None,
        }
    }

    /// `dyn TellHandler<M>`-style trait object, after auto-deref: the
    /// rsactor trait name and its arguments.
    pub fn handler_trait(&self) -> Option<(&str, &[Ty])> {
        let Ty::Dyn(bounds) = self.auto_deref() else {
            return None;
        };
        bounds.iter().find_map(|bound| match bound {
            Ty::Rsactor { name, args }
                if matches!(
                    name.as_str(),
                    "TellHandler" | "AskHandler" | "WeakTellHandler" | "WeakAskHandler"
                ) =>
            {
                Some((name.as_str(), args.as_slice()))
            }
            _ => None,
        })
    }

    /// A type nothing states.
    pub fn undetermined() -> Ty {
        Ty::Unknown {
            text: "_".to_string(),
            args: Vec::new(),
            named: false,
        }
    }

    fn is_undetermined(&self) -> bool {
        matches!(self, Ty::Unknown { text, .. } if text == "_")
    }

    /// A type written in a declaration with the parameters `params`, as seen
    /// from a use of the declaration with `args`. The name of a parameter means
    /// nothing there, so one that has no argument is undetermined.
    pub fn instantiate(&self, params: &[String], args: &[Ty]) -> Ty {
        self.rebuild(&|ty| match ty {
            Ty::Generic(name) => params
                .iter()
                .position(|p| *p == name)
                .and_then(|i| args.get(i).cloned())
                .unwrap_or_else(Ty::undetermined),
            // The same as the type written without them.
            Ty::Decl { id, args, inferred } if args.iter().all(Ty::is_undetermined) => Ty::Decl {
                id,
                args: Vec::new(),
                inferred,
            },
            other => other,
        })
    }

    /// The type with `f` applied to every type in it, innermost first. What
    /// `f` returns is not visited again.
    pub fn rebuild(&self, f: &dyn Fn(Ty) -> Ty) -> Ty {
        let all = |items: &[Ty]| -> Vec<Ty> { items.iter().map(|t| t.rebuild(f)).collect() };
        f(match self {
            Ty::Decl { id, args, inferred } => Ty::Decl {
                id: *id,
                args: all(args),
                inferred: *inferred,
            },
            Ty::Rsactor { name, args } => Ty::Rsactor {
                name: name.clone(),
                args: all(args),
            },
            Ty::Std { path, args } => Ty::Std {
                path: path.clone(),
                args: all(args),
            },
            Ty::External {
                path,
                args,
                unseen,
                inferred,
            } => Ty::External {
                path: path.clone(),
                args: all(args),
                unseen: *unseen,
                inferred: *inferred,
            },
            Ty::Ref(inner) => Ty::Ref(Box::new(inner.rebuild(f))),
            Ty::Slice(inner) => Ty::Slice(Box::new(inner.rebuild(f))),
            Ty::Iter(inner) => Ty::Iter(Box::new(inner.rebuild(f))),
            Ty::Future(inner) => Ty::Future(Box::new(inner.rebuild(f))),
            Ty::Tuple(items) => Ty::Tuple(all(items)),
            Ty::Dyn(items) => Ty::Dyn(all(items)),
            Ty::ImplTrait(items) => Ty::ImplTrait(all(items)),
            Ty::Unknown { text, args, named } => Ty::Unknown {
                text: text.clone(),
                args: all(args),
                named: *named,
            },
            Ty::Generic(_) | Ty::Written(_) => self.clone(),
        })
    }

    /// The type as reached through a name that was itself inferred. `String`,
    /// `rsactor::Error` and `()` have no place for the mark, so they become a
    /// [`Ty::External`] with the same path, which prints like them.
    pub fn into_inferred(self) -> Ty {
        let external = |path, args, unseen| Ty::External {
            path,
            args,
            unseen,
            inferred: true,
        };
        self.rebuild(&|ty| match ty {
            Ty::Decl { id, args, .. } => Ty::Decl {
                id,
                args,
                inferred: true,
            },
            Ty::External {
                path, args, unseen, ..
            } => external(path, args, unseen),
            Ty::Std { path, args } if args.is_empty() => external(path, args, None),
            Ty::Rsactor { name, args } if args.is_empty() => {
                external(format!("rsactor::{name}"), args, None)
            }
            Ty::Tuple(items) if items.is_empty() => external("()".to_string(), items, None),
            other => other,
        })
    }

    /// Whether the type depends on something that is not known here: a generic
    /// parameter, the type behind an `impl Trait`, or a type nothing states.
    pub fn has_generic(&self) -> bool {
        match self {
            Ty::Generic(_) | Ty::ImplTrait(_) => true,
            Ty::Written(_) => false,
            Ty::Decl { args, .. }
            | Ty::Rsactor { args, .. }
            | Ty::Std { args, .. }
            | Ty::External { args, .. }
            | Ty::Tuple(args)
            | Ty::Dyn(args) => args.iter().any(Ty::has_generic),
            Ty::Ref(inner) | Ty::Slice(inner) | Ty::Iter(inner) | Ty::Future(inner) => {
                inner.has_generic()
            }
            Ty::Unknown { args, .. } => self.is_undetermined() || args.iter().any(Ty::has_generic),
        }
    }

    /// Weakest judgement that went into this type. For a declared type that
    /// leaves out what is undetermined in its arguments: the declaration is
    /// known without them.
    pub fn resolution(&self) -> Resolution {
        let weakest = |own: Resolution, args: &[Ty]| {
            args.iter().fold(own, |acc, a| acc.weakest(a.resolution()))
        };
        match self {
            Ty::Decl { args, inferred, .. } => {
                let stated = args.iter().filter(|a| !a.is_undetermined());
                stated.fold(name_resolution(*inferred), |acc, a| {
                    acc.weakest(a.resolution())
                })
            }
            Ty::Rsactor { args, .. } | Ty::Std { args, .. } => weakest(Resolution::Exact, args),
            Ty::External { args, inferred, .. } => weakest(name_resolution(*inferred), args),
            Ty::Generic(_) | Ty::Written(_) => Resolution::Exact,
            Ty::Ref(inner) | Ty::Slice(inner) => inner.resolution(),
            Ty::Tuple(items) | Ty::Dyn(items) | Ty::ImplTrait(items) => {
                weakest(Resolution::Exact, items)
            }
            // Which iterator or future it is, the scanner does not know.
            Ty::Iter(_) | Ty::Future(_) | Ty::Unknown { .. } => Resolution::Unresolved,
        }
    }

    fn render(&self, index: &Index, paths: Paths) -> String {
        let args = |args: &[Ty]| -> String {
            if args.is_empty() {
                String::new()
            } else {
                let inner: Vec<String> = args.iter().map(|a| a.render(index, paths)).collect();
                format!("<{}>", inner.join(", "))
            }
        };
        let name = |path: &str| -> String {
            match paths {
                Paths::Last => last_segment(path).to_string(),
                Paths::Full | Paths::Unique => path.to_string(),
            }
        };
        // The path of a type in a scanned crate.
        let scanned = |krate: usize, path: &str| -> String {
            let mut crates = index.crates.iter().enumerate();
            let spec = &index.crates[krate].spec;
            if paths == Paths::Unique && crates.any(|(c, k)| c != krate && k.spec.name == spec.name)
            {
                format!("{}:{path}", spec.target)
            } else {
                name(path)
            }
        };
        match self {
            Ty::Decl { id, args: a, .. } => {
                let base = scanned(index.decls[*id].krate, &index.decl_path(*id));
                format!("{base}{}", args(a))
            }
            Ty::Rsactor { name: n, args: a } => {
                format!("{}{}", name(&format!("rsactor::{n}")), args(a))
            }
            Ty::Std { path, args: a } | Ty::External { path, args: a, .. } => {
                let base = match self {
                    Ty::External {
                        unseen: Some(krate),
                        ..
                    } => scanned(*krate, path),
                    _ => name(path),
                };
                // `FnOnce(u32)` keeps its parenthesised arguments verbatim.
                match a.as_slice() {
                    [Ty::Unknown { text, .. }] if text.starts_with('(') => format!("{base}{text}"),
                    _ => format!("{base}{}", args(a)),
                }
            }
            Ty::Generic(text) | Ty::Written(text) | Ty::Unknown { text, .. } => text.clone(),
            Ty::Ref(inner) => format!("&{}", inner.render(index, paths)),
            Ty::Tuple(items) => {
                let inner: Vec<String> = items.iter().map(|i| i.render(index, paths)).collect();
                format!("({})", inner.join(", "))
            }
            Ty::Slice(inner) => format!("[{}]", inner.render(index, paths)),
            Ty::Iter(inner) => format!("Iterator<{}>", inner.render(index, paths)),
            Ty::Future(inner) => format!("Future<{}>", inner.render(index, paths)),
            Ty::Dyn(bounds) => {
                let inner: Vec<String> = bounds.iter().map(|b| b.render(index, paths)).collect();
                format!("dyn {}", inner.join(" + "))
            }
            Ty::ImplTrait(bounds) => {
                let inner: Vec<String> = bounds.iter().map(|b| b.render(index, paths)).collect();
                format!("impl {}", inner.join(" + "))
            }
        }
    }
}
