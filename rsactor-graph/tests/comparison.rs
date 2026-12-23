// Copyright 2022 Jeff Kim <hiking90@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! `Ty::compare` for every way two places can write a type, over
//! `tests/fixtures/comparison`.

use std::collections::BTreeMap;
use std::path::Path;

use rsactor_graph::crate_tree::Crate;
use rsactor_graph::model::Report;
use rsactor_graph::resolve::Index;
use rsactor_graph::types::Compared::{self, Different, Same, Unclear};
use rsactor_graph::types::{Ty, TyCtx};
use rsactor_graph::CrateSpec;

/// A type is the field of a struct `Types`, named by the module of the lib or
/// by the target the struct is in.
const TABLE: &[(&str, &str, Compared)] = &[
    // The declaration is read.
    ("by_name.user", "by_path.user", Same),
    ("by_name.user", "scanned_glob.user", Same),
    ("by_name.renamed", "by_name.user", Same),
    ("by_name.user", "by_path.other_user", Different),
    ("by_name.user", "by_name.order", Different),
    // Aliases.
    ("aliases.account", "by_name.user", Same),
    ("aliases.users", "by_name.users", Same),
    ("aliases.no_argument", "by_name.users", Unclear),
    ("aliases.declared_per_cfg", "by_name.user", Unclear),
    ("aliases.imported_per_cfg", "by_name.user", Unclear),
    // Targets.
    ("lib:comparison.ping", "bin:comparison.ping", Different),
    ("lib:comparison.ping", "bin:comparison.lib_ping", Same),
    ("bin:comparison.msgs_ping", "bin:other.msgs_ping", Different),
    ("lib:comparison.ticket", "bin:comparison.ticket", Unclear),
    ("lib:comparison.ticket", "bin:other.ticket", Unclear),
    ("bin:comparison.ticket", "bin:other.ticket", Different),
    // Neither declaration is read.
    ("by_name.ticket", "by_path.ticket", Same),
    ("by_name.ticket", "proto_glob.ticket", Unclear),
    ("by_name.shutdown", "outside_glob.shutdown", Unclear),
    ("by_name.shutdown", "by_path.shutdown", Same),
    ("by_name.duration", "by_path.tokio_duration", Unclear),
    ("by_name.shutdown", "by_path.event", Different),
    ("outside_glob.shutdown", "another_glob.shutdown", Unclear),
    ("outside_glob.shutdown", "outside_glob.user", Different),
    ("by_path.prelude_error", "by_name.rsactor_error", Unclear),
    ("by_name.fmt_error", "by_name.rsactor_error", Different),
    // One is.
    ("outside_glob.user", "by_name.user", Unclear),
    ("outside_glob.shutdown", "by_name.user", Different),
    ("by_path.event", "by_name.event", Different),
    ("by_name.duration", "by_path.duration", Different),
    ("by_path.proto_user", "by_name.user", Unclear),
    // Inferred.
    ("inferred.order", "by_name.order", Unclear),
    ("inferred.order", "inferred.proto_order", Unclear),
    ("inferred.order", "outside_glob.order", Unclear),
    ("inferred.order", "by_name.user", Different),
    // Arguments.
    ("by_name.saved_user", "by_path.saved_user", Same),
    ("by_name.saved_user", "by_name.saved_order", Different),
    ("by_name.saved", "by_name.saved_user", Unclear),
    ("by_name.saved", "by_path.saved", Unclear),
    ("by_name.generic_saved", "by_name.saved_user", Unclear),
    ("by_name.generic_users", "by_name.users", Unclear),
    ("by_name.generic", "by_name.user", Unclear),
    ("by_name.generic_task", "by_name.task", Unclear),
    ("inferred.orders", "by_name.users", Different),
    (
        "outside_glob.shared_shutdown",
        "by_name.shared_shutdown",
        Unclear,
    ),
    (
        "outside_glob.shared_shutdown",
        "by_name.shared_event",
        Different,
    ),
    ("by_name.frame_4", "by_name.frame_8", Unclear),
    ("by_name.bytes_4", "by_name.bytes_8", Unclear),
    ("by_name.stream_user", "by_name.stream_order", Unclear),
    ("by_name.job", "by_path.job", Unclear),
    // The aliases of rsactor.
    ("by_name.rsactor_result", "by_name.std_result", Same),
    ("by_name.rsactor_result", "by_name.string_result", Different),
    ("by_name.rsactor_result", "by_name.anyhow_result", Unclear),
    ("by_name.box_future", "by_name.pinned", Unclear),
    // Types without a name.
    ("by_name.unit", "by_path.unit", Same),
    ("by_name.pair", "by_name.single", Different),
    ("by_name.pair", "by_name.user", Different),
    ("by_name.text", "by_path.text", Same),
    ("by_name.text", "by_name.string", Different),
    ("by_name.task_send", "by_name.send_task", Same),
    ("by_name.task_send", "by_name.task", Different),
];

/// The types in the fixture by the name [`TABLE`] gives them.
fn field_types(index: &Index) -> BTreeMap<String, Ty> {
    let mut types = BTreeMap::new();
    for (krate, tree) in index.crates.iter().enumerate() {
        for (id, module) in tree.modules.iter().enumerate() {
            let place = match module.path.as_slice() {
                [] => tree.spec.target.clone(),
                path => path.join("::"),
            };
            for (item, declared) in module.items.iter().enumerate() {
                let syn::Item::Struct(declared) = declared else {
                    continue;
                };
                if declared.ident != "Types" {
                    continue;
                }
                let decl = index.decl_at(krate, id, item).expect("a declaration");
                let cx = TyCtx {
                    index,
                    krate,
                    module: id,
                    generics: &index.decls[decl].generics,
                    self_ty: None,
                    blocks: &[],
                };
                for field in &declared.fields {
                    let name = field.ident.as_ref().expect("a named field");
                    types.insert(format!("{place}.{name}"), cx.resolve(&field.ty));
                }
            }
        }
    }
    types
}

#[test]
fn two_types_are_the_same_or_different_only_if_that_is_known() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/comparison");
    let mut report = Report::default();
    let targets = [
        ("lib:comparison", "comparison", "src/lib.rs"),
        ("bin:comparison", "comparison", "src/main.rs"),
        ("bin:other", "other", "src/other.rs"),
    ];
    let crates = targets.map(|(target, name, root)| {
        let spec = CrateSpec {
            name: name.to_string(),
            target: target.to_string(),
            root: dir.join(root),
            renames: Default::default(),
        };
        Crate::load(spec, true, &dir, &mut report)
    });
    let index = Index::build(&crates);
    let types = field_types(&index);

    let mut wrong = Vec::new();
    for (left, right, expected) in TABLE {
        let (a, b) = (&types[*left], &types[*right]);
        let both = [a.compare(b, &index), b.compare(a, &index)];
        if both != [*expected; 2] {
            wrong.push(format!(
                "{left} and {right}: {both:?} and not {expected:?}\n  {a:?}\n  {b:?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
