// Copyright 2022 Jeff Kim <hiking90@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Loads a crate's module tree from its root file.
//!
//! Inline `mod x { .. }` bodies are moved into their own [`Module`], so every
//! module owns exactly the items written directly inside it. `#[cfg(test)]`
//! modules and items are dropped here, before anything else sees them:
//! test-only code is not part of the application's topology.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use syn::ext::IdentExt;
use syn::punctuated::Punctuated;
use syn::{Attribute, Expr, Item, Meta, Stmt, Token, Visibility};

use crate::model::{Category, Location, Report};
use crate::CrateSpec;

pub type ModId = usize;

pub struct Module {
    /// Path segments below the crate root; empty for the root module.
    pub path: Vec<String>,
    /// Visibility of the `mod` item; the crate root is never looked up by
    /// name, so its value does not matter.
    pub vis: Visibility,
    /// The `mod` item is under a `cfg`, written on it or at the top of its file.
    pub cfg: bool,
    /// Source file the module's items come from.
    pub file: PathBuf,
    pub parent: Option<ModId>,
    /// Several modules of one name are `cfg` alternatives.
    pub children: BTreeMap<String, Vec<ModId>>,
    pub items: Vec<Item>,
}

pub struct Crate {
    pub spec: CrateSpec,
    /// Call sites in a target crate produce edges; other crates only supply
    /// declarations.
    pub is_target: bool,
    /// `modules[0]` is the crate root.
    pub modules: Vec<Module>,
}

/// Where a module's own `mod foo;` declarations look for files, and what a
/// `#[path]` attribute is relative to.
struct Dirs {
    /// Directory for `mod foo;` → `<children>/foo.rs` or `<children>/foo/mod.rs`.
    children: PathBuf,
    /// Base for `#[path = ".."]`: the directory of the source file, or the
    /// same directory as `children` inside an inline module.
    path_attr_base: PathBuf,
}

impl Crate {
    pub fn load(spec: CrateSpec, is_target: bool, base: &Path, report: &mut Report) -> Crate {
        let mut krate = Crate {
            spec,
            is_target,
            modules: Vec::new(),
        };
        let root = krate.spec.root.clone();
        let (items, _) = parse_file(&root, base, report).unwrap_or_default();
        let dir = root.parent().map(Path::to_path_buf).unwrap_or_default();
        let dirs = Dirs {
            children: dir.clone(),
            path_attr_base: dir,
        };
        let mut seen = HashSet::new();
        seen.insert(root.clone());
        krate.add_module(None, Vec::new(), root, dirs, items, base, report, &mut seen);
        krate
    }

    /// Full path of a module, starting with the crate name.
    pub fn module_path(&self, id: ModId) -> Vec<String> {
        let mut path = vec![self.spec.name.clone()];
        path.extend(self.modules[id].path.iter().cloned());
        path
    }

    #[allow(clippy::too_many_arguments)]
    fn add_module(
        &mut self,
        parent: Option<ModId>,
        path: Vec<String>,
        file: PathBuf,
        dirs: Dirs,
        items: Vec<Item>,
        base: &Path,
        report: &mut Report,
        seen: &mut HashSet<PathBuf>,
    ) -> ModId {
        let id = self.modules.len();
        self.modules.push(Module {
            path: path.clone(),
            vis: Visibility::Inherited,
            cfg: false,
            file: file.clone(),
            parent,
            children: BTreeMap::new(),
            items: Vec::new(),
        });

        let mut kept = Vec::new();
        for item in items {
            if is_cfg_test(item_attrs(&item)) || is_test_fn(&item) {
                continue;
            }
            let Item::Mod(module) = item else {
                kept.push(item);
                continue;
            };
            let name = module.ident.to_string();
            // `mod r#async;` lives in `async.rs`.
            let file_name = module.ident.unraw().to_string();
            let mut child_path = path.clone();
            child_path.push(name.clone());

            let mut cfg = has_cfg(&module.attrs);
            let child = match module.content {
                Some((_, inner)) => {
                    let dir = match path_attr(&module.attrs) {
                        Some(path) => dirs.path_attr_base.join(path),
                        None => dirs.children.join(&file_name),
                    };
                    let child_dirs = Dirs {
                        children: dir.clone(),
                        path_attr_base: dir,
                    };
                    self.add_module(
                        Some(id),
                        child_path,
                        file.clone(),
                        child_dirs,
                        inner,
                        base,
                        report,
                        seen,
                    )
                }
                None => {
                    let location = location_of(&file, module.ident.span(), base);
                    let Some(child_file) = locate_module_file(&module.attrs, &file_name, &dirs)
                    else {
                        report.push(
                            Category::Declaration,
                            location,
                            None,
                            format!("module file for `mod {name};` not found"),
                        );
                        continue;
                    };
                    // `cfg` alternatives that differ in visibility only:
                    // `#[cfg(a)] pub mod x;` and `#[cfg(not(a))] mod x;`.
                    let same = self.modules[id].children.get(&name);
                    let same = same.into_iter().flatten().copied();
                    let loaded = same
                        .into_iter()
                        .find(|&m| self.modules[m].file == child_file);
                    if let Some(loaded) = loaded {
                        if matches!(module.vis, Visibility::Public(_)) {
                            self.modules[loaded].vis = module.vis;
                        }
                        continue;
                    }
                    if !seen.insert(child_file.clone()) {
                        report.push(
                            Category::Declaration,
                            location,
                            None,
                            format!("module file {} loaded twice", relative(&child_file, base)),
                        );
                        continue;
                    }
                    let parsed = parse_file(&child_file, base, report);
                    let (inner, cfg_in_file) = parsed.unwrap_or_default();
                    cfg |= cfg_in_file;
                    let file_dir = child_file
                        .parent()
                        .map(Path::to_path_buf)
                        .unwrap_or_default();
                    let child_dirs = Dirs {
                        // rustc treats a file loaded through `#[path]` like a
                        // `mod.rs`: its own modules live next to it.
                        children: match path_attr(&module.attrs) {
                            Some(_) => file_dir.clone(),
                            None => module_dir_of(&child_file),
                        },
                        path_attr_base: file_dir,
                    };
                    self.add_module(
                        Some(id),
                        child_path,
                        child_file,
                        child_dirs,
                        inner,
                        base,
                        report,
                        seen,
                    )
                }
            };
            self.modules[child].vis = module.vis;
            self.modules[child].cfg = cfg;
            let children = &mut self.modules[id].children;
            children.entry(name).or_default().push(child);
        }
        self.modules[id].items = kept;
        id
    }
}

/// The items of a file, and whether it is under a `cfg` of its own: a
/// `#![cfg(unix)]` at the top takes away the `mod` item too.
fn parse_file(path: &Path, base: &Path, report: &mut Report) -> Option<(Vec<Item>, bool)> {
    let location = Location {
        file: relative(path, base),
        line: 1,
    };
    let source = match std::fs::read_to_string(path) {
        Ok(source) => source,
        Err(error) => {
            report.push(
                Category::Declaration,
                location,
                None,
                format!("cannot read: {error}"),
            );
            return None;
        }
    };
    match syn::parse_file(&source) {
        // `#![cfg(test)]` at the top of a module file.
        Ok(file) if is_cfg_test(&file.attrs) => Some((Vec::new(), true)),
        Ok(file) => Some((file.items, has_cfg(&file.attrs))),
        Err(error) => {
            report.push(
                Category::Declaration,
                location,
                None,
                format!("cannot parse: {error}"),
            );
            None
        }
    }
}

fn locate_module_file(attrs: &[Attribute], name: &str, dirs: &Dirs) -> Option<PathBuf> {
    if let Some(path) = path_attr(attrs) {
        let file = dirs.path_attr_base.join(path);
        return file.is_file().then_some(file);
    }
    let flat = dirs.children.join(format!("{name}.rs"));
    if flat.is_file() {
        return Some(flat);
    }
    let nested = dirs.children.join(name).join("mod.rs");
    nested.is_file().then_some(nested)
}

/// Directory searched by `mod foo;` inside `file`: next to a `mod.rs`, or in a
/// directory named after a non-`mod.rs` file.
fn module_dir_of(file: &Path) -> PathBuf {
    let parent = file.parent().map(Path::to_path_buf).unwrap_or_default();
    match file.file_stem().and_then(|stem| stem.to_str()) {
        Some("mod") | None => parent,
        Some(stem) => parent.join(stem),
    }
}

fn path_attr(attrs: &[Attribute]) -> Option<String> {
    attrs.iter().find_map(|attr| {
        let Meta::NameValue(name_value) = &attr.meta else {
            return None;
        };
        if !name_value.path.is_ident("path") {
            return None;
        }
        match &name_value.value {
            syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(lit),
                ..
            }) => Some(lit.value()),
            _ => None,
        }
    })
}

/// `#[cfg(test)]` and `#[cfg(all(test, ..))]`. Predicates are not evaluated
/// in general; only test-only code is recognised, because it is excluded
/// from the scan.
pub fn is_cfg_test(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("cfg")
            && attr
                .parse_args::<Meta>()
                .is_ok_and(|predicate| requires_test(&predicate))
    })
}

/// `test`, or `all(..)` with such a predicate among its own arguments. A
/// `test` inside `any(..)` is only one of several ways to be compiled in.
fn requires_test(predicate: &Meta) -> bool {
    match predicate {
        Meta::Path(path) => path.is_ident("test"),
        Meta::List(list) if list.path.is_ident("all") => list
            .parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
            .is_ok_and(|all| all.iter().any(requires_test)),
        _ => false,
    }
}

/// Under a `cfg`, so another declaration of the same name may take its place.
pub fn has_cfg(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| attr.path().is_ident("cfg"))
}

/// `#[test]`, `#[tokio::test]`: test-only without a `cfg` of its own.
fn is_test_fn(item: &Item) -> bool {
    let Item::Fn(f) = item else { return false };
    f.attrs.iter().any(|attr| {
        let last = attr.path().segments.last();
        last.is_some_and(|segment| segment.ident == "test")
    })
}

/// The attributes written in front of a statement.
pub fn stmt_attrs(stmt: &Stmt) -> &[Attribute] {
    match stmt {
        Stmt::Local(local) => &local.attrs,
        Stmt::Item(item) => item_attrs(item),
        Stmt::Expr(expr, _) => expr_attrs(expr),
        Stmt::Macro(mac) => &mac.attrs,
    }
}

/// syn attaches the attributes of a statement to the leftmost operand of its
/// expression.
fn expr_attrs(expr: &Expr) -> &[Attribute] {
    macro_rules! attrs_of {
        ($($variant:ident)*) => {
            match expr {
                Expr::Assign(e) => expr_attrs(&e.left),
                Expr::Binary(e) => expr_attrs(&e.left),
                Expr::Cast(e) => expr_attrs(&e.expr),
                $(Expr::$variant(e) => &e.attrs,)*
                _ => &[],
            }
        };
    }
    attrs_of! {
        Array Async Await Block Break Call Closure Const Continue Field ForLoop Group If Index
        Let Lit Loop Macro Match MethodCall Paren Path Range Reference Repeat Return Struct Try
        Tuple Unary Unsafe While
    }
}

pub fn item_attrs(item: &Item) -> &[Attribute] {
    match item {
        Item::Const(i) => &i.attrs,
        Item::Enum(i) => &i.attrs,
        Item::ExternCrate(i) => &i.attrs,
        Item::Fn(i) => &i.attrs,
        Item::ForeignMod(i) => &i.attrs,
        Item::Impl(i) => &i.attrs,
        Item::Macro(i) => &i.attrs,
        Item::Mod(i) => &i.attrs,
        Item::Static(i) => &i.attrs,
        Item::Struct(i) => &i.attrs,
        Item::Trait(i) => &i.attrs,
        Item::TraitAlias(i) => &i.attrs,
        Item::Type(i) => &i.attrs,
        Item::Union(i) => &i.attrs,
        Item::Use(i) => &i.attrs,
        _ => &[],
    }
}

pub fn location_of(file: &Path, span: proc_macro2::Span, base: &Path) -> Location {
    Location {
        file: relative(file, base),
        line: span.start().line,
    }
}

pub fn relative(path: &Path, base: &Path) -> String {
    let Ok(shown) = path.strip_prefix(base) else {
        return path.display().to_string();
    };
    shown
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// `quote` prints tokens separated by spaces (`Box < dyn Fn () >`). Keep a
/// space only between two word characters, so `dyn Fn` survives and the rest
/// collapses (`Box<dyn Fn()>`).
pub fn compact_tokens(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '\'';
    let mut out = String::with_capacity(text.len());
    for (i, &c) in chars.iter().enumerate() {
        if c == ' ' {
            let prev = out.chars().last();
            let next = chars[i + 1..].iter().copied().find(|&n| n != ' ');
            if let (Some(p), Some(n)) = (prev, next) {
                if word(p) && word(n) {
                    out.push(' ');
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}
