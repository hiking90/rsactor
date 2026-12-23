// Copyright 2022 Jeff Kim <hiking90@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Name resolution, body typing and module loading over the source trees in
//! `tests/fixtures/`. Each case is one module of a fixture, and a test states
//! everything the scan says about that module: edges and report entries.

use std::path::Path;

use rsactor_graph::model::{Category, EdgeKind, Node, Output, Resolution};
use rsactor_graph::{scan, CrateSpec, ScanInput};

fn spec(kind: &str, name: &str, dir: &Path, root: &str) -> CrateSpec {
    CrateSpec {
        name: name.to_string(),
        target: format!("{kind}:{name}"),
        root: dir.join(root),
        renames: Default::default(),
    }
}

/// Scans `tests/fixtures/<name>`: its lib, and its bin if it has one.
fn scan_fixture(name: &str) -> Output {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    let mut targets = vec![spec("lib", name, &dir, "src/lib.rs")];
    if dir.join("src/main.rs").exists() {
        targets.push(spec("bin", name, &dir, "src/main.rs"));
    }
    scan(&ScanInput {
        name: name.to_string(),
        targets,
        declarations: Vec::new(),
        base_dir: dir,
    })
}

/// Path of the item a node id stands for, without the crate name.
fn short<'a>(output: &Output, id: &'a str) -> &'a str {
    if id.starts_with("unknown:") {
        return "?";
    }
    let path = match id.split_once(':') {
        Some(("actor" | "fn", rest)) => rest.splitn(3, ':').nth(2).unwrap(),
        _ => id,
    };
    path.strip_prefix(&format!("{}::", output.name))
        .unwrap_or(path)
}

/// Every edge as `from -> to: kind message`, sorted. A resolution other than
/// exact is spelled out, and so is a repeated location.
fn edges(output: &Output) -> Vec<String> {
    let krate = format!("{}::", output.name);
    let mark = |what: &str, r: Resolution| match r {
        Resolution::Exact | Resolution::Unresolved => String::new(),
        Resolution::Assumed => format!(" ({what} assumed)"),
        Resolution::Inferred => format!(" ({what} inferred)"),
    };
    let mut lines: Vec<String> = output
        .graph
        .edges
        .iter()
        .map(|e| {
            let what = match e.kind {
                EdgeKind::Holds => "holds".to_string(),
                EdgeKind::Spawn => e.variant.clone().unwrap_or("spawn".to_string()),
                EdgeKind::Tell | EdgeKind::Ask => format!(
                    "{} {}",
                    if e.kind == EdgeKind::Tell {
                        "tell"
                    } else {
                        "ask"
                    },
                    e.message.as_deref().unwrap_or("?").replace(&krate, "")
                ),
            };
            let times = match e.locations.len() {
                1 => String::new(),
                n => format!(" x{n}"),
            };
            format!(
                "{} -> {}: {what}{}{}{times}",
                short(output, &e.from),
                short(output, &e.to),
                mark("receiver", e.receiver_resolution),
                mark("message", e.message_resolution),
            )
        })
        .collect();
    lines.sort();
    lines
}

/// The edges that leave an item of `module`, with the module name dropped.
fn edges_of(output: &Output, module: &str) -> Vec<String> {
    let prefix = format!("{module}::");
    edges(output)
        .iter()
        .filter_map(|line| line.strip_prefix(&prefix))
        .map(|line| line.replace(&prefix, ""))
        .collect()
}

/// `category: detail` of the report entries sent from an item of `module`.
fn reports_of(output: &Output, module: &str) -> Vec<String> {
    let krate = format!("{}::", output.name);
    let prefix = format!("{krate}{module}::");
    output
        .report
        .entries
        .iter()
        .filter(|e| e.sender.as_ref().is_some_and(|s| s.contains(&prefix)))
        .map(|e| {
            let detail = e.detail.replace(&prefix, "").replace(&krate, "");
            format!("{}: {detail}", e.category.as_str())
        })
        .collect()
}

/// Asserts the edges that leave `module`, and that no call in it is reported.
/// A `declaration` entry has no sender, so it is not seen here.
#[track_caller]
fn assert_edges(output: &Output, module: &str, expected: &[&str]) {
    assert_eq!(edges_of(output, module), expected, "edges of {module}");
    let reports = reports_of(output, module);
    assert!(reports.is_empty(), "reports of {module}: {reports:#?}");
}

fn actor_paths(output: &Output) -> Vec<&str> {
    output.actors().map(|a| short(output, &a.id)).collect()
}

#[test]
fn a_glob_supplies_only_the_names_its_target_has() {
    let output = scan_fixture("names");
    assert_edges(
        &output,
        "enum_glob",
        &["go -> Router: spawn", "go -> Router: tell Job"],
    );
    assert_edges(
        &output,
        "block_glob",
        &[
            "known_crates -> Router: tell Job",
            "variants -> Router: spawn",
            "variants -> Router: tell Job",
        ],
    );
}

#[test]
fn a_glob_leaves_private_names_out() {
    let output = scan_fixture("names");
    assert_edges(
        &output,
        "private_names",
        &[
            "boot::boot -> Router: spawn",
            "boot::boot -> Router: tell msgs::Ping",
            "boot::child::go -> Router: tell msgs::Ping",
        ],
    );
}

#[test]
fn a_module_reached_twice_shows_what_either_glob_sees() {
    let output = scan_fixture("names");
    assert_edges(
        &output,
        "two_ways",
        &["parent::child::go -> parent::Vault: tell parent::Secret"],
    );
}

#[test]
fn a_named_import_shadows_the_first_segment_of_a_glob() {
    let output = scan_fixture("names");
    assert_eq!(
        edges_of(&output, "shadowed_root"),
        ["inner::go -> Router: tell ?"]
    );
}

#[test]
fn containers_resolve_through_a_std_glob() {
    let output = scan_fixture("names");
    assert_edges(
        &output,
        "std_glob",
        &["Hub -> Router: holds", "Hub -> Router: tell Job"],
    );
    // The fields of `std_values::Meter` cannot be an `ActorRef` either.
    let declarations = declarations(&output);
    assert!(declarations.is_empty(), "{declarations:#?}");
}

#[test]
fn a_macro_import_does_not_hide_its_crate() {
    let output = scan_fixture("names");
    let handler = "handlers:AskHandler:names::Job:anyhow::Result<u32>";
    assert_edges(
        &output,
        "macro_of_its_crate",
        &[
            &format!("in_a_body -> {handler}: ask Job"),
            &format!("with_the_macro::One -> {handler}: holds"),
            &format!("without::Two -> {handler}: holds"),
        ],
    );
}

/// What each combination of declarations in the fixture leads to. `?` is one
/// that nothing in the source decides, which has to be reported.
#[test]
fn one_name_declared_more_than_once() {
    let output = scan_fixture("one_name");
    let table: &[(&str, &[&str])] = &[
        // A scanned item, and an import that may be a macro.
        ("inline", &["inline::error::Worker"]),
        ("inline_cfg_import", &["inline_cfg_import::error::Worker"]),
        ("cfg_inline_import", &["cfg_inline_import::error::Worker"]),
        ("cfg_inline_cfg_import", &["?"]),
        ("reexport", &["reexport::error::Worker"]),
        ("alone", &["alone::Event"]),
        ("alone_cfg_import", &["alone_cfg_import::Event"]),
        ("cfg_alone_cfg_import", &["?"]),
        ("scanned_import", &["real::Event", "real::error::Worker"]),
        (
            "scanned_cfg_import",
            &["real::Event", "real::error::Worker"],
        ),
        ("inline_cfg_macro", &["inline_cfg_macro::error::Worker"]),
        ("cfg_inline_cfg_scanned", &["?"]),
        ("in_a_body", &["real::error::Worker"]),
        ("file_cfg_import", &["file_cfg_import::counter::Worker"]),
        ("cfg_file_cfg_import", &["?"]),
        // Two imports that are not scanned.
        ("imports", &["?"]),
        ("cfg_imports", &["?"]),
        // A macro named like the crate or module that has it.
        ("of_its_crate", &["anyhow::Worker"]),
        ("cfg_of_its_crate", &["anyhow::Worker"]),
        ("of_its_module", &["color_eyre::eyre::Worker"]),
        ("cfg_of_its_module", &["color_eyre::eyre::Worker"]),
        ("of_its_module_cfg_macro", &["color_eyre::eyre::Worker"]),
        ("macro_of_its_module_only", &["eyre::Worker"]),
        (
            "of_a_scanned_module",
            &["of_a_scanned_module::error::Worker"],
        ),
        ("cfg_inline_cfg_of_its_module", &["?"]),
    ];
    let edges = edges(&output);
    for (case, expected) in table {
        let from = format!("{case}::go -> ");
        let mut found: Vec<&str> = edges
            .iter()
            .filter_map(|line| line.strip_prefix(&from)?.strip_suffix(": spawn"))
            .map(|to| to.trim_start_matches("external_actor:"))
            .collect();
        let reported = judged(&output, case);
        found.extend(reported.iter().map(|_| "?"));
        assert_eq!(found, *expected, "{case}: {reported:?}");
    }
    let spawns: usize = table.iter().map(|(_, expected)| expected.len()).sum();
    assert_eq!(edges.len() + output.report.entries.len(), spawns);
}

#[test]
fn modules_and_functions_have_their_own_namespace() {
    let output = scan_fixture("names");
    assert_edges(
        &output,
        "namespaces",
        &["feed -> Router: tell Job", "sup::boot -> Router: spawn"],
    );
}

#[test]
fn a_block_level_use_can_start_at_another() {
    let output = scan_fixture("names");
    assert_edges(&output, "block_chain", &["go -> Router: tell msgs::Ping"]);
}

#[test]
fn an_alias_found_by_its_last_segment_stays_inferred() {
    let output = scan_fixture("names");
    assert_edges(
        &output,
        "inferred_alias",
        &["Front -> Router: holds (receiver inferred)"],
    );
}

#[test]
fn const_arguments_do_not_shift_type_arguments() {
    let output = scan_fixture("names");
    assert_edges(&output, "const_params", &["feed -> Router: tell Job x2"]);
}

/// Without a fixed set of glob targets this scan does not finish.
#[test]
fn many_external_globs_do_not_multiply_the_lookup() {
    let output = scan_fixture("external_globs");
    assert_eq!(actor_paths(&output), ["app::Worker"]);
    // `Job` comes from a glob whose path starts at a glob-supplied name.
    let worker = output.actors().next().unwrap();
    assert_eq!(worker.messages.len(), 1);
    assert_eq!(
        worker.messages[0].key,
        "external_globs::reexports::inner::Job"
    );
    assert_eq!(worker.messages[0].resolution, Resolution::Exact);
}

#[test]
fn functions_of_a_lib_and_a_bin_stay_apart() {
    let output = scan_fixture("same_fn");
    assert_eq!(
        edges(&output),
        [
            "boot -> Router: tell Job",
            "external -> Cache: tell Job",
            "feed -> Router: tell Job",
            "run -> Router: spawn",
        ]
    );
    assert!(output.report.entries.is_empty(), "{:#?}", output.report);
}

#[test]
fn cfg_alternatives_all_count() {
    let output = scan_fixture("cfg_split");
    // One node per id, and `Probe` is not test-only.
    assert_eq!(
        actor_paths(&output),
        ["A", "B", "Probe", "Split", "watcher::Watcher"]
    );
    let messages = |path: &str| -> Vec<(String, Vec<String>)> {
        output
            .actors()
            .find(|a| short(&output, &a.id) == path)
            .unwrap()
            .messages
            .iter()
            .map(|m| (m.label.clone(), m.cfg.clone()))
            .collect()
    };
    // Both alternatives handle `Poll`, which is listed once.
    assert_eq!(
        messages("watcher::Watcher"),
        [("Poll".to_string(), vec![]), ("Rescan".to_string(), vec![])]
    );
    // The `cfg` of the impl block belongs to its handlers.
    let dump = messages("A");
    assert_eq!(dump.len(), 1);
    assert_eq!(dump[0].1.len(), 1, "{dump:?}");
    assert!(dump[0].1[0].contains("debug"), "{dump:?}");

    assert_eq!(
        edges(&output),
        [
            "Split -> A: holds",
            "Split -> B: holds",
            "either -> ?: tell Rescan",
            "kick -> watcher::Watcher: tell Rescan",
        ]
    );
    // No cross-check entry for `kick`: one alternative handles `Rescan`.
    let categories: Vec<_> = output.report.entries.iter().map(|e| e.category).collect();
    assert_eq!(
        categories,
        [Category::UnresolvedEdge],
        "{:#?}",
        output.report
    );
}

#[test]
fn handler_nodes_keep_generic_arguments() {
    let output = scan_fixture("generics");
    let mut handlers: Vec<(String, Vec<&str>)> = output
        .graph
        .nodes
        .iter()
        .filter_map(|n| match n {
            Node::Handlers(h) => Some(h),
            _ => None,
        })
        .map(|h| {
            let reply = match &h.reply_label {
                Some(reply) => format!(", {reply}"),
                None => String::new(),
            };
            let mut candidates: Vec<&str> =
                h.candidates.iter().map(|id| short(&output, id)).collect();
            candidates.sort();
            (
                format!("{}<{}{reply}>", h.handler, h.message_label),
                candidates,
            )
        })
        .collect();
    handlers.sort();
    // `AnyIndex` handles `Saved<T>` for every `T`. Nothing stands for the
    // generic handlers of `Bus`.
    assert_eq!(
        handlers,
        [
            (
                "AskHandler<Job, Saved<User>>".to_string(),
                vec!["UserIndex"]
            ),
            (
                "TellHandler<Saved<Order>>".to_string(),
                vec!["AnyIndex", "OrderIndex"]
            ),
            (
                "TellHandler<Saved<User>>".to_string(),
                vec!["AnyIndex", "UserIndex"]
            ),
        ]
    );
}

#[test]
fn a_generic_parameter_names_no_actor_and_no_message() {
    let output = scan_fixture("generics");
    let external: Vec<_> = output
        .graph
        .nodes
        .iter()
        .filter(|n| matches!(n, Node::ExternalActor(_)))
        .collect();
    assert!(external.is_empty(), "{external:#?}");

    // The fields of `Bus` are reported instead of drawn.
    let mut declarations: Vec<&str> = output
        .report
        .entries
        .iter()
        .filter(|e| e.category == Category::Declaration)
        .map(|e| e.detail.as_str())
        .collect();
    declarations.sort();
    assert_eq!(declarations.len(), 4, "{declarations:#?}");
    for ty in [
        "ActorRef<S::Next>",
        "TellHandler<<S as Stage>::Out>",
        "TellHandler<E>",
        "TellHandler<S::Out>",
    ] {
        assert!(
            declarations.iter().any(|d| d.contains(ty)),
            "no {ty}: {declarations:#?}"
        );
    }

    let bus: Vec<String> = edges(&output)
        .into_iter()
        .filter(|e| e.starts_with("Bus"))
        .collect();
    assert_eq!(bus, ["Bus -> UserIndex: tell ?"]);
    let mut categories: Vec<_> = output
        .report
        .entries
        .iter()
        .filter(|e| e.sender.is_some())
        .map(|e| e.category)
        .collect();
    categories.sort();
    assert_eq!(
        categories,
        [
            Category::UnresolvedEdge,
            Category::UnsupportedReceiver,
            Category::UnsupportedReceiver,
        ],
        "{:#?}",
        output.report
    );
}

#[test]
fn module_files_are_found_where_rustc_looks() {
    let output = scan_fixture("tree");
    assert!(output.report.entries.is_empty(), "{:#?}", output.report);
    // `probe.rs` is test-only from its first line.
    assert_eq!(
        actor_paths(&output),
        [
            "extra::nested::Deep",
            "plain::inline::inner::Inner",
            "plain::moved::leaf::Leaf",
            "r#async::Raw",
            "shown::Shown",
        ]
    );
}

#[test]
fn self_paths_resolve_in_bodies() {
    let output = scan_fixture("bodies");
    assert_edges(
        &output,
        "self_paths",
        &[
            "Client::destructure -> Router: tell Job",
            "Command::begin -> Router: tell Command",
            "Command::halt -> Router: tell Command",
            "Outlet::send -> Router: tell Job",
        ],
    );
    // `spawn(Self {})` in an impl of the actor.
    assert!(
        edges(&output).contains(&"Router::start -> Router: spawn".to_string()),
        "{:#?}",
        edges(&output)
    );
}

#[test]
fn clones_and_std_calls_keep_the_type() {
    let output = scan_fixture("bodies");
    assert_edges(
        &output,
        "clones",
        &[
            "by_ref -> Router: tell Job",
            "range -> Router: tell Job",
            "rsactor_result -> Router: tell Job",
            "ufcs -> Router: tell Job x2",
        ],
    );
}

#[test]
fn chained_adapters_type_every_closure() {
    let output = scan_fixture("bodies");
    assert_edges(&output, "adapters", &["chained -> Router: tell Job"]);
}

#[test]
fn a_renamed_spawn_function_is_a_spawn() {
    let output = scan_fixture("bodies");
    assert_edges(
        &output,
        "renamed_spawn",
        &[
            "boot -> Router: spawn",
            "boot -> Router: spawn_with_options",
        ],
    );
}

#[test]
fn token_scans_report_spawns_and_turbofish_sends() {
    let output = scan_fixture("bodies");
    assert_eq!(
        edges_of(&output, "token_scan"),
        ["pinned -> Router: tell Job"]
    );
    let reports: Vec<(String, String)> = output
        .report
        .entries
        .iter()
        .filter(|e| e.category == Category::MacroCandidate)
        .map(|e| {
            let sender = e.sender.clone().unwrap();
            (
                sender.rsplit("::").next().unwrap().to_string(),
                e.detail.clone(),
            )
        })
        .collect();
    let count = |fn_name: &str, text: &str| {
        reports
            .iter()
            .filter(|(s, d)| s == fn_name && d.contains(text) && d.contains("select!"))
            .count()
    };
    assert_eq!(count("supervise", "`spawn(..)`"), 1, "{reports:#?}");
    assert_eq!(count("supervise", "`rsactor::spawn(..)`"), 1);
    assert_eq!(count("supervise", "`start(..)`"), 1);
    assert_eq!(count("forward", "`.tell(..)`"), 1, "{reports:#?}");
    assert_eq!(count("forward", "`ActorRef::tell(..)`"), 1, "{reports:#?}");
    // `rsactor::ActorRef::<Router>::tell(..)`
    let turbofish = "`rsactor::ActorRef::tell(..)`";
    assert_eq!(count("forward", turbofish), 1, "{reports:#?}");
    assert_eq!(count("unrelated", ""), 0, "{reports:#?}");
}

#[test]
fn initializers_are_senders() {
    let output = scan_fixture("bodies");
    assert_eq!(
        edges_of(&output, "initializers"),
        [
            "Boot::START -> Router: spawn",
            "Holder::START -> Router: spawn",
            "ROUTER -> Router: spawn",
            "START -> Router: spawn",
        ]
    );
    // `lazy_static!` in item position, and the body of a `macro_rules!`.
    assert_eq!(
        reports_of(&output, "initializers"),
        [
            "macro-candidate: `spawn(..)` inside `lazy_static!`",
            "macro-candidate: `spawn(..)` inside `start!`",
        ]
    );
}

#[test]
fn a_receiver_that_contains_an_actor_is_reported() {
    let output = scan_fixture("bodies");
    assert!(edges_of(&output, "wrappers").is_empty());
    let reports = reports_of(&output, "wrappers");
    assert_eq!(reports.len(), 3, "{reports:#?}");
    assert!(
        reports
            .iter()
            .all(|r| r.starts_with("unsupported-receiver")),
        "{reports:#?}"
    );
}

#[test]
fn a_receiver_known_only_in_part_is_reported() {
    let output = scan_fixture("bodies");
    assert!(edges_of(&output, "decorators").is_empty());
    // `push` is left out: everything in a `Stack<Job>` is known.
    assert_eq!(
        reports_of(&output, "decorators"),
        [
            "unsupported-receiver: .tell(Job) on wrapper type `Retry`",
            "unsupported-receiver: .tell(Job) on wrapper type `Retry`",
            "unsupported-receiver: .tell(Job) on wrapper type `Metered`",
        ]
    );
}

#[test]
fn generics_of_a_callee_do_not_reach_the_caller() {
    let output = scan_fixture("bodies");
    assert_eq!(
        edges_of(&output, "callee_generics"),
        [
            "feed -> Router: tell ?",
            "opened -> Router: tell ?",
            "retagged -> Router: tell Tagged<T>",
            "wrapped -> Router: tell ?",
        ]
    );
    let reports = reports_of(&output, "callee_generics");
    let of = |category: &str| reports.iter().filter(|r| r.starts_with(category)).count();
    assert_eq!(of("unresolved-edge"), 3, "{reports:#?}");
    // `Router` really does not handle `Tagged`.
    assert_eq!(of("cross-check"), 1, "{reports:#?}");
    assert_eq!(reports.len(), 4, "{reports:#?}");
}

#[test]
fn aliases_expand_in_expression_paths() {
    let output = scan_fixture("bodies");
    assert_edges(
        &output,
        "aliases",
        &[
            "feed -> Router: tell Job x2",
            "feed -> Router: tell self_paths::Command",
        ],
    );
}

#[test]
fn local_names_shadow_module_functions() {
    let output = scan_fixture("bodies");
    assert_eq!(
        edges_of(&output, "shadows"),
        [
            "closure -> ?: tell Job",
            "initializer -> ?: tell Job",
            "nested_fn -> ?: tell Job",
            "nested_fn::sibling -> ?: tell Job",
            "other -> Cache: tell Job",
        ]
    );
    let reports = reports_of(&output, "shadows");
    assert_eq!(reports.len(), 4, "{reports:#?}");
    assert!(
        reports.iter().all(|r| r.starts_with("unresolved-edge")),
        "{reports:#?}"
    );
}

#[test]
fn impls_inside_functions_see_the_block_level_use() {
    let output = scan_fixture("bodies");
    // `Client::poke` is `#[cfg(test)]`.
    let edges = edges_of(&output, "nested_impl");
    assert_eq!(edges.len(), 1, "{edges:#?}");
    assert!(edges[0].ends_with("go -> Router: spawn"), "{edges:#?}");
    let reports = reports_of(&output, "nested_impl");
    assert!(reports.is_empty(), "{reports:#?}");
}

#[test]
fn a_message_can_send_itself() {
    let output = scan_fixture("bodies");
    assert!(
        edges(&output).contains(&"Job::send_to -> Router: tell Job".to_string()),
        "{:#?}",
        edges(&output)
    );
}

/// `sender: category` of the report entries sent from an item of `module`,
/// the sender without its module.
fn judged(output: &Output, module: &str) -> Vec<String> {
    let prefix = format!("{}::{module}::", output.name);
    let mut lines: Vec<String> = output
        .report
        .entries
        .iter()
        .filter_map(|e| {
            let sender = e.sender.as_ref()?.split_once(&prefix)?.1;
            Some(format!("{sender}: {}", e.category.as_str()))
        })
        .collect();
    lines.sort();
    lines
}

fn declarations(output: &Output) -> Vec<&str> {
    let entries = output.report.entries.iter();
    entries
        .filter(|e| e.category == Category::Declaration)
        .map(|e| e.detail.as_str())
        .collect()
}

/// The candidates of the handler node whose id ends with `types`.
fn candidates<'a>(output: &'a Output, types: &str) -> Vec<&'a str> {
    let nodes = output.graph.nodes.iter();
    let found: Vec<_> = nodes
        .filter_map(|n| match n {
            Node::Handlers(h) if h.id.ends_with(types) => Some(h),
            _ => None,
        })
        .collect();
    assert_eq!(found.len(), 1, "{types}: {found:#?}");
    let ids = found[0].candidates.iter();
    ids.map(|id| short(output, id)).collect()
}

#[test]
fn cfg_alternatives_of_a_name_must_agree() {
    let output = scan_fixture("alternatives");
    assert_eq!(
        edges_of(&output, "imports"),
        [
            "both_agree -> Router: tell Job",
            "they_differ -> ?: tell Job",
        ]
    );
    assert_eq!(
        judged(&output, "imports"),
        [
            "received: unsupported-receiver",
            "start: unresolved-spawn",
            "they_differ: unresolved-edge",
        ]
    );
    for module in ["globs", "block_imports"] {
        assert!(edges_of(&output, module).is_empty(), "{module}");
        assert_eq!(judged(&output, module), ["start: unresolved-spawn"]);
    }
    assert_eq!(
        edges_of(&output, "outer_scope"),
        ["hidden -> mock::Store: spawn"]
    );
    assert_eq!(judged(&output, "outer_scope"), ["start: unresolved-spawn"]);
    assert_eq!(
        edges_of(&output, "modules"),
        [
            "both_agree -> Router: tell Job",
            "sys::inside -> Router: tell Job x2",
            "sys::link::go -> Router: tell Job",
            "they_differ -> ?: tell Job",
            "through_a_field -> ?: tell Job",
        ]
    );
    assert_edges(&output, "one_sided", &["start -> imp::Watcher: spawn"]);
    assert_eq!(
        edges_of(&output, "aliases"),
        ["both_agree -> Router: tell Job"]
    );
    assert_eq!(
        judged(&output, "aliases"),
        ["they_differ: unsupported-receiver"]
    );
}

#[test]
fn cfg_alternatives_of_a_binding_or_a_field_must_agree() {
    let output = scan_fixture("alternatives");
    assert_eq!(
        edges_of(&output, "bindings"),
        [
            "block_value -> ?: tell Job",
            "block_with_a_log -> Router: tell Job",
            "lets -> ?: tell Job",
            "params -> ?: tell Job",
            "same_type -> Router: tell Job",
        ]
    );
    assert_eq!(
        edges_of(&output, "fields"),
        [
            "Client::field -> ?: tell Job",
            "Client::other -> Router: tell Job",
            "pattern -> ?: tell Job",
            "position -> ?: tell Job",
            "strukt -> ?: tell Job",
        ]
    );
}

#[test]
fn self_args_is_that_of_the_impl_around_it() {
    let output = scan_fixture("alternatives");
    assert_edges(
        &output,
        "args",
        &[
            "Hub -> Cache: holds",
            "Hub -> Router: holds",
            "Hub -> Router: tell Job",
        ],
    );
    // The `Args` of a trait that is not `Actor`.
    let edges = edges(&output);
    assert!(
        edges.contains(&"Cache::feed -> Router: tell ?".to_string()),
        "{edges:#?}"
    );
}

#[test]
fn types_that_differ_in_an_argument_do_not_agree() {
    let output = scan_fixture("alternatives");
    assert_eq!(
        edges_of(&output, "arguments"),
        [
            "differing_branches -> ?: tell Job",
            "methods -> ?: tell Job",
            "one_branch_shows_more -> Router: tell Job",
        ]
    );
}

/// A lookup that tried every combination of alternatives, or that did not
/// notice the loop, would not end.
#[test]
fn alternatives_that_lead_to_each_other_end() {
    let output = scan_fixture("alternatives");
    assert!(edges_of(&output, "layers").is_empty());
    assert_eq!(
        judged(&output, "layers"),
        ["go: unsupported-receiver", "go: unsupported-receiver"]
    );
    assert!(edges_of(&output, "ring").is_empty());
    assert_eq!(judged(&output, "ring"), ["go: unsupported-receiver"]);
    // Every way through this loop ends at `Router`.
    assert_edges(&output, "mutual", &["go -> Router: tell Job x2"]);
}

#[test]
fn an_import_names_a_type_even_if_its_declaration_is_not_seen() {
    let output = scan_fixture("unseen");
    // Not the `Order` of the glob, or not without a mark.
    assert_edges(
        &output,
        "explicit_import",
        &["place -> Stock: tell domain::Order (message inferred)"],
    );
    let stock = output
        .actors()
        .find(|a| a.path.ends_with("explicit_import::Stock"))
        .unwrap();
    assert_eq!(stock.messages[0].resolution, Resolution::Inferred);

    // `crate::proto::Ping` and `super::proto::Ping`.
    assert_eq!(
        candidates(&output, "unseen::proto::Ping"),
        ["one_key::taker::Taker"]
    );
    assert_eq!(
        edges_of(&output, "imported_actor"),
        [
            "go -> external_actor:unseen::proto::Watcher: spawn",
            "go -> external_actor:unseen::proto::Watcher: tell Job",
        ]
    );
    // `WatcherRef` may be an alias of an `ActorRef`.
    assert_eq!(
        judged(&output, "imported_actor"),
        [
            "behind_an_alias: unsupported-receiver",
            "behind_an_alias: unsupported-receiver",
        ]
    );
    let declarations = declarations(&output);
    assert!(
        declarations
            .iter()
            .any(|d| d.starts_with("holds `WatcherRef`")),
        "{declarations:#?}"
    );
}

#[test]
fn a_path_into_a_module_is_one_type_everywhere() {
    let output = scan_fixture("unseen");
    let handler = "TellHandler:unseen::domain::Order";
    assert_edges(
        &output,
        "around_a_glob",
        &[
            &format!("Gateway -> handlers:{handler}: holds (receiver inferred)"),
            "in_a_body -> shelf::Shelf: tell domain::Order (message inferred)",
            "place -> shelf::Shelf: tell domain::Order (message inferred)",
        ],
    );
    assert_eq!(
        candidates(&output, handler),
        ["explicit_import::Stock", "around_a_glob::shelf::Shelf"]
    );

    // An alias of the same name is not another type.
    assert_edges(
        &output,
        "alias_of_one_name",
        &[
            "aliased -> Desk: tell proto::Ticket",
            "direct -> Desk: tell proto::Ticket",
        ],
    );
}

#[test]
fn an_inferred_reply_marks_the_handler() {
    let output = scan_fixture("unseen");
    let handler = "handlers:AskHandler:unseen::Job:unseen::domain::Order";
    assert_edges(
        &output,
        "inferred_reply",
        &[
            &format!("Clerk -> {handler}: holds (receiver inferred)"),
            &format!("go -> {handler}: ask Job (receiver inferred)"),
        ],
    );
}

#[test]
fn what_an_inferred_type_contains_is_inferred() {
    let output = scan_fixture("unseen");
    assert_edges(
        &output,
        "inferred",
        &[
            "constructor -> Stock: tell domain::Note (message inferred)",
            "field -> Stock: tell domain::Item (message inferred)",
            "field_of_rsactor -> Stock: tell rsactor::MetricsSnapshot (message inferred)",
            "method -> Stock: tell domain::Item (message inferred)",
            "pattern -> Stock: tell domain::Item (message inferred)",
        ],
    );
}

#[test]
fn an_inferred_std_type_is_marked_and_still_matches() {
    let output = scan_fixture("unseen");
    let node = "handlers:AskHandler:std::string::String:bool";
    assert_edges(
        &output,
        "inferred_std",
        &[
            "external_actor -> external_actor:audit::Audit: tell Job (receiver inferred)",
            &format!("handlers -> {node}: ask std::string::String (receiver inferred)"),
            "handlers -> handlers:AskHandler:unseen::Flush:(): ask Flush (receiver inferred)",
            "handlers -> handlers:TellHandler:(): tell () (receiver inferred)",
            "messages -> Cache: tell std::string::String (message inferred) x2",
            &format!("no_glob -> {node}: ask std::string::String"),
        ],
    );
    for types in [
        "AskHandler:std::string::String:bool",
        "inferred_std::Flush:()",
        "TellHandler:()",
    ] {
        assert_eq!(candidates(&output, types), ["inferred_std::Cache"]);
    }
    // `no_glob` is scanned after `handlers`, and its judgement is the better one.
    let Some(Node::Handlers(names)) = output.node(node) else {
        panic!("{node}");
    };
    assert_eq!(names.resolution, Resolution::Exact);
}

#[test]
fn an_impl_of_a_guessed_type_is_not_that_of_an_actor() {
    let output = scan_fixture("unseen");
    let sends: Vec<String> = edges(&output)
        .into_iter()
        .filter(|e| e.contains("Session") || e.contains("Gauge"))
        .collect();
    assert_eq!(
        sends,
        [
            "Gauge::watch -> Router: tell Job",
            "crate::proto::Session::close -> Router: tell Job",
        ]
    );
    let paths = actor_paths(&output);
    assert!(paths.contains(&"impls::session::Session"), "{paths:?}");
    assert!(!paths.contains(&"impls::config::Gauge"), "{paths:?}");
    let expected = "cannot resolve the type of this impl: Gauge";
    assert!(declarations(&output).contains(&expected));

    // Its methods and its `Deref` are not those of the declared type.
    assert_eq!(edges_of(&output, "impls"), ["declared -> ?: tell Job"]);
    assert_eq!(judged(&output, "impls"), ["declared: unresolved-edge"]);
}

#[test]
fn a_send_on_a_guessed_type_is_not_dropped() {
    let output = scan_fixture("unseen");
    assert!(edges_of(&output, "guessed_wrapper").is_empty());
    let reported = "unsupported-receiver: .tell(Job) on wrapper type `Handle`";
    assert_eq!(
        reports_of(&output, "guessed_wrapper"),
        [reported, reported],
        "`flush_all` and `in_a_field`, and not `declared`"
    );
}

/// The replies of the edges that leave an item of `module`, sorted.
fn replies_of(output: &Output, module: &str) -> Vec<String> {
    let krate = format!("{}::", output.name);
    let prefix = format!("{module}::");
    let mut lines: Vec<String> = output
        .graph
        .edges
        .iter()
        .filter_map(|e| {
            let from = short(output, &e.from).strip_prefix(&prefix)?;
            let message = e.message.as_deref()?.replace(&krate, "");
            let reply = e.reply.as_deref().unwrap_or("not shown");
            Some(format!("{from}: {message} -> {reply}"))
        })
        .collect();
    lines.sort();
    lines
}

#[test]
fn a_handler_of_an_unknown_type_answers_no_send() {
    let output = scan_fixture("untold");
    assert_eq!(
        replies_of(&output, "listener"),
        [
            "Admin::flush: Flush -> u64",
            "Admin::misjudged: Config -> not shown",
        ]
    );
    assert_eq!(
        reports_of(&output, "listener"),
        [
            "cross-check: cannot tell whether `Listener` handles `Config`: the type of a \
             message it handles is not known"
        ]
    );

    // `Arc<Settings>` is no more known than `Settings`.
    assert_eq!(
        replies_of(&output, "containers"),
        [
            "every_vec: std::vec::Vec<Flush> -> u32",
            "input: std::boxed::Box<Config> -> not shown",
            "shared: std::sync::Arc<Config> -> not shown",
        ]
    );
    assert_eq!(
        judged(&output, "containers"),
        ["input: cross-check", "shared: cross-check"]
    );

    // Nor does it make `Config` a message that some actor handles.
    assert!(edges_of(&output, "unknown_receiver").is_empty());
    assert_eq!(judged(&output, "unknown_receiver"), ["go: unclassified"]);
}

#[test]
fn a_handler_that_takes_a_message_rules_out_those_that_may() {
    let output = scan_fixture("untold");
    assert_eq!(
        replies_of(&output, "versions"),
        [
            "place: proto::v1::PlaceOrder -> u32",
            "place: proto::v2::PlaceOrder -> u64",
        ]
    );
    assert!(judged(&output, "versions").is_empty());
    // Not if it is there under a `cfg` only.
    assert_eq!(
        replies_of(&output, "per_cfg"),
        ["stop: proto::v1::Shutdown -> not shown"]
    );
    assert!(judged(&output, "per_cfg").is_empty());
}

#[test]
fn a_literal_that_any_generic_actor_may_take_is_a_guess() {
    let output = scan_fixture("untold");
    assert_edges(
        &output,
        "spawns",
        &[
            "literal -> Router: spawn (receiver inferred)",
            "literal -> Router: tell Flush (receiver inferred)",
            "turbofish -> Router: spawn",
            "turbofish -> Router: tell Flush",
        ],
    );
}

/// The candidates of the handler node `id` without the crate name, those that
/// are not certain marked.
fn marked_candidates(output: &Output, id: &str) -> Vec<String> {
    let Some(Node::Handlers(node)) = output.node(id) else {
        panic!("{id}: {:#?}", output.graph.nodes);
    };
    let ids = node.candidates.iter();
    ids.map(|id| {
        let inferred = node.inferred_candidates.contains(id);
        let mark = if inferred { " (inferred)" } else { "" };
        format!("{id}{mark}")
    })
    .collect()
}

#[test]
fn a_possible_receiver_is_a_candidate_that_is_marked() {
    let output = scan_fixture("comparison");
    // `Stock` imports both messages with a glob, the others by name.
    let orders = "handlers:AskHandler:lib:comparison:comparison::proto::PlaceOrder:u32";
    assert_eq!(
        marked_candidates(&output, orders),
        [
            "actor:lib:comparison:comparison::stock::Stock (inferred)",
            "actor:lib:comparison:comparison::archive::Archive",
        ]
    );
    assert_eq!(
        marked_candidates(&output, "handlers:TellHandler:shared_msgs::Shutdown"),
        ["actor:lib:comparison:comparison::stock::Stock (inferred)"]
    );
    let dot = rsactor_graph::render::to_dot(&output);
    let label = "candidates: comparison::stock::Stock (inferred), comparison::archive::Archive";
    assert!(dot.contains(label), "{dot}");

    // Nor does the send get a `cross-check`.
    assert_edges(
        &output,
        "checkout",
        &[
            &format!("Checkout -> {orders}: holds"),
            "Checkout -> handlers:TellHandler:shared_msgs::Shutdown: holds",
            "Checkout -> stock::Stock: ask proto::PlaceOrder",
            "Checkout -> stock::Stock: holds",
            "Checkout -> stock::Stock: tell shared_msgs::Shutdown",
        ],
    );
}

#[test]
fn a_spawn_of_what_may_be_the_args_of_another_actor_is_reported() {
    let output = scan_fixture("comparison");
    assert!(edges_of(&output, "accounts").is_empty());
    let reports = reports_of(&output, "accounts");
    let expected = "unresolved-spawn: `spawn(User { .. })`: `User` derives `Actor`, but is or may \
                    be `type Args` of server::Server too";
    assert_eq!(reports, [expected]);
}

#[test]
fn types_of_a_lib_and_a_bin_with_one_path_are_two() {
    let output = scan_fixture("comparison");
    for target in ["lib:comparison", "bin:comparison"] {
        assert_eq!(
            marked_candidates(
                &output,
                &format!("handlers:TellHandler:{target}:comparison::Ping")
            ),
            [
                &format!("actor:{target}:comparison::Worker"),
                "actor:bin:comparison:comparison::Both",
            ]
        );
    }
    let both = output.actors().find(|a| a.path == "comparison::Both");
    let messages = both.unwrap().messages.iter();
    let keys: Vec<&str> = messages.map(|m| m.key.as_str()).collect();
    assert_eq!(keys, ["comparison::Ping", "comparison::Ping"]);
}

#[test]
fn the_result_of_rsactor_is_what_it_is_an_alias_of() {
    let output = scan_fixture("comparison");
    let types = "Load:std::result::Result<u32, rsactor::Error>";
    assert_eq!(candidates(&output, types), ["results::Loader"]);
    let id = format!("handlers:AskHandler:lib:comparison:comparison::results::{types}");
    assert_eq!(
        marked_candidates(&output, &id),
        ["actor:lib:comparison:comparison::results::Loader"]
    );
    // Both fields of `Page`.
    let nodes = output.graph.nodes.iter();
    let of_load = nodes.filter(|n| n.id().starts_with("handlers:") && n.id().contains("Load"));
    assert_eq!(of_load.count(), 1);
}

#[test]
fn a_handler_of_an_unread_message_is_marked() {
    let output = scan_fixture("unseen");
    let node = output.node("handlers:TellHandler:Event").unwrap();
    let Node::Handlers(node) = node else {
        panic!("{node:?}");
    };
    assert_eq!(node.resolution, Resolution::Unresolved);
    let dot = rsactor_graph::render::to_dot(&output);
    assert!(
        dot.contains("\"TellHandler<Event> (unresolved)\\n"),
        "{dot}"
    );
}

#[test]
fn items_of_a_body_hide_those_of_the_module() {
    let output = scan_fixture("unseen");
    assert_eq!(
        edges_of(&output, "body_items"),
        ["message -> Worker: tell ?", "module -> Worker: tell ?"]
    );
    assert_eq!(
        judged(&output, "body_items"),
        [
            "actor: unresolved-spawn",
            "actor: unsupported-receiver",
            "message: unresolved-edge",
            "module: unresolved-edge",
        ]
    );
}

#[test]
fn a_variant_that_is_not_seen_is_no_struct() {
    let output = scan_fixture("unseen");
    assert_eq!(edges_of(&output, "variants"), ["go -> Router: tell ?"]);
    assert_edges(
        &output,
        "rsactor_glob",
        &["sender::go -> Listener: tell Event"],
    );
}

#[test]
fn a_glob_of_a_body_may_hide_a_name_of_the_module() {
    let output = scan_fixture("unseen");
    assert_edges(
        &output,
        "hidden_by_a_glob",
        &[
            "external -> Router: tell Job (message inferred)",
            "std -> Router: tell Job",
        ],
    );
    assert_eq!(candidates(&output, "&str"), ["primitives::echo::Echo"]);
}

#[test]
fn references_in_an_unresolved_container_are_held() {
    let output = scan_fixture("unseen");
    assert_edges(
        &output,
        "containers",
        &[
            "Hub -> Router: holds",
            "Hub -> handlers:TellHandler:unseen::Job: holds",
        ],
    );
    // Only the container that shows no reference is reported.
    let mut declarations = declarations(&output);
    declarations.retain(|d| d.contains("OnceCell") || d.contains("Mutex"));
    assert_eq!(declarations.len(), 1, "{declarations:#?}");
    assert!(declarations[0].starts_with("holds `OnceCell<String>`"));
}

#[test]
fn declarations_in_macro_arguments_are_reported() {
    let output = scan_fixture("unseen");
    let mut declarations = declarations(&output);
    declarations.retain(|d| d.contains('!'));
    assert_eq!(
        declarations,
        [
            "`mod unix;` in `cfg_if!` is not read",
            "`#[derive(Actor)]` in `cfg_if!` is not read",
            "`#[message_handlers]` in `cfg_if!` is not read",
            "the included file in `include!` is not read",
        ]
    );
}

#[test]
fn a_module_does_not_hide_an_attribute() {
    let output = scan_fixture("unseen");
    let router = output
        .actors()
        .find(|a| short(&output, &a.id) == "Router")
        .unwrap();
    let labels: Vec<&str> = router.messages.iter().map(|m| m.label.as_str()).collect();
    assert_eq!(labels, ["Job", "Late"]);
}

#[test]
fn a_future_is_not_its_output() {
    let output = scan_fixture("typing");
    assert_eq!(
        edges_of(&output, "futures"),
        [
            "async_fn -> Router: tell Job",
            "box_future -> Router: tell Job",
            "later -> Router: tell Job",
            "message -> Router: tell ?",
            "pinned -> ?: tell Job",
        ]
    );
    assert_eq!(
        judged(&output, "futures"),
        ["message: unresolved-edge", "pinned: unresolved-edge"]
    );
}

#[test]
fn sends_in_macros_are_reported() {
    let output = scan_fixture("typing");
    assert!(edges_of(&output, "macros").is_empty());
    assert_eq!(
        judged(&output, "macros"),
        [
            "Client::retry!: macro-candidate",
            "guard: macro-candidate",
            "send_or_log!: macro-candidate",
            "start!: macro-candidate",
            "start_one_of!: macro-candidate",
        ]
    );
}

#[test]
fn a_spawn_function_passed_on_is_a_spawn() {
    let output = scan_fixture("typing");
    assert_eq!(
        edges_of(&output, "spawn_values"),
        ["called -> Router: spawn", "typed -> Router: spawn"]
    );
    assert_eq!(
        judged(&output, "spawn_values"),
        ["untyped: unresolved-spawn"]
    );
}

#[test]
fn a_generic_parameter_inside_a_message_is_not_determined() {
    let output = scan_fixture("typing");
    assert_eq!(
        edges_of(&output, "generic_messages"),
        [
            "given -> Router: tell std::vec::Vec<Job>",
            "impl_trait -> Bus: tell ?",
            "omitted -> Router: tell ?",
            "parameter -> Bus: tell ?",
        ]
    );
    assert_eq!(
        judged(&output, "generic_messages"),
        [
            "impl_trait: unresolved-edge",
            "omitted: unresolved-edge",
            "parameter: unresolved-edge",
        ]
    );
    // The `A` of an alias is not that of the struct around it.
    assert!(edges_of(&output, "omitted_arguments").is_empty());
    assert_eq!(
        judged(&output, "omitted_arguments"),
        ["go: unsupported-receiver"]
    );
}

#[test]
fn cloned_items_are_owned() {
    let output = scan_fixture("typing");
    assert_edges(
        &output,
        "cloned",
        &[
            "Queue::copied -> Router: tell Job",
            "Queue::iterator -> Router: tell Job",
            "Queue::option -> Router: tell Job",
        ],
    );
}

#[test]
fn items_of_std_containers_have_the_type_std_gives() {
    let output = scan_fixture("typing");
    assert_edges(
        &output,
        "containers",
        &[
            "as_deref -> Sink: tell Job x5",
            "as_deref -> Sink: tell std::string::String",
            "clone_by_path -> Sink: tell std::sync::Arc<Job>",
            "dereferenced -> Sink: tell Job x2",
            "dereferenced -> Sink: tell std::boxed::Box<Job>",
            "dereferenced -> Sink: tell std::sync::Arc<Job> x4",
            "maps -> Sink: tell &str x6",
            "part -> Sink: tell std::vec::Vec<Job>",
            "pointers -> Sink: tell std::boxed::Box<Job>",
            "pointers -> Sink: tell std::sync::Arc<Job>",
            "references -> Sink: tell &Job x6",
        ],
    );
}

#[test]
fn a_deref_that_is_not_read_gives_no_type() {
    let output = scan_fixture("typing");
    assert_eq!(
        edges_of(&output, "deref_impls"),
        [
            "Shared::inside -> Router: tell Job",
            "declared -> Router: tell ?",
            "of_std -> Router: tell Job",
        ]
    );
    assert_eq!(
        judged(&output, "deref_impls"),
        ["declared: unresolved-edge"]
    );
}

#[test]
fn a_clone_through_a_guard_or_of_a_borrowed_type_is_another_type() {
    let output = scan_fixture("typing");
    assert_edges(
        &output,
        "other_clones",
        &[
            "Shared::cloned -> Sink: tell Snapshot x5",
            "Shared::cloned -> Sink: tell std::sync::Arc<Snapshot>",
            "Shared::dereferenced -> Sink: tell Snapshot x3",
            "Shared::dereferenced -> Sink: tell std::sync::Arc<Snapshot>",
            "Shared::guards -> Sink: tell Snapshot x3",
            "boxed -> Sink: tell std::boxed::Box<dyn Event>",
            "owned -> Sink: tell std::ffi::CString",
            "owned -> Sink: tell std::ffi::OsString",
            "owned -> Sink: tell std::path::PathBuf",
        ],
    );
}

#[test]
fn self_has_the_type_written_after_it() {
    let output = scan_fixture("typing");
    assert_edges(
        &output,
        "typed_self",
        &[
            "Event::borrowed -> Bus: tell std::sync::Arc<Event>",
            "Event::inner -> Bus: tell Event",
            "Event::owned -> Bus: tell std::sync::Arc<Event>",
            "Event::pinned -> Bus: tell Event",
        ],
    );
}

#[test]
fn none_in_a_pattern_binds_nothing() {
    let output = scan_fixture("typing");
    assert_eq!(
        edges_of(&output, "nothing"),
        [
            "Links::both -> ?: tell Job x2",
            "Links::found -> ?: tell Job"
        ]
    );
    assert_eq!(
        judged(&output, "nothing"),
        [
            "Links::both: unresolved-edge",
            "Links::both: unresolved-edge",
            "Links::found: unresolved-edge",
        ]
    );
}

#[test]
fn a_reply_is_that_of_the_handler_with_the_same_arguments() {
    let output = scan_fixture("typing");
    let reply = |from: &str| {
        let sent = |e: &&rsactor_graph::model::Edge| e.from.ends_with(from);
        let edge = output.graph.edges.iter().find(sent).unwrap();
        edge.reply.as_deref()
    };
    assert_eq!(reply("replies::argument"), Some("Option<Order>"));
    // Either handler of `Get<_>`.
    assert_eq!(reply("replies::argument_unknown"), None);
    assert_eq!(reply("replies::generic_handler"), Some("u32"));
    assert_eq!(reply("replies::dereferenced"), Some("u32"));
    assert_eq!(reply("replies::unit"), None);
    assert_eq!(judged(&output, "replies"), ["not_handled: cross-check"]);
}

#[test]
fn a_generic_parameter_rules_no_candidate_out() {
    let output = scan_fixture("typing");
    let of = |types| candidates(&output, types);
    assert_eq!(
        of("Get:std::option::Option<typing::candidates::User>"),
        ["candidates::Store"]
    );
    assert_eq!(
        of("std::vec::Vec<typing::candidates::User>"),
        ["candidates::Store"]
    );
    assert!(of("Get:u32").is_empty());
    assert_eq!(
        of("dyn typing::candidates::Task<typing::candidates::User>>"),
        ["candidates::Loader"]
    );
    // `rsactor::Result<u32>` written out.
    assert_eq!(
        of("Load:std::result::Result<u32, rsactor::Error>"),
        ["candidates::Loader"]
    );
    assert!(of("Load:std::result::Result<u32, std::string::String>").is_empty());
}

#[test]
fn less_common_forms_of_a_send() {
    let output = scan_fixture("typing");
    assert_eq!(
        edges_of(&output, "other_forms"),
        [
            "erased -> handlers:TellHandler:typing::Job: tell ?",
            "rest_of_a_slice -> Router: tell Job",
            "tuple_index -> Router: spawn",
            "tuple_index -> Router: tell Job",
        ]
    );
    assert_eq!(
        judged(&output, "other_forms"),
        [
            "erased: unresolved-edge",
            "on_a_slice: unsupported-receiver",
            "on_a_weak_handler: unsupported-receiver",
            "qualified: ufcs",
            "renamed: ufcs",
            "through_an_alias: ufcs",
        ]
    );
    assert_eq!(
        edges_of(&output, "not_a_message"),
        [
            "trait_call -> Router: tell ?",
            "unit_variant -> Router: tell Cmd",
        ]
    );
}

#[test]
fn an_option_or_a_branch_keeps_the_type() {
    let output = scan_fixture("typing");
    assert_edges(
        &output,
        "choices",
        &[
            "Pool::a_default -> Router: tell Job x2",
            "Pool::branches -> Router: tell Job x2",
            "Pool::or_an_error -> Router: tell Job x2",
            "Pool::taken -> Router: tell Job",
        ],
    );
}

#[test]
fn renamed_macros_and_traits_keep_their_role() {
    let output = scan_fixture("declarations");
    assert_edges(
        &output,
        "renamed",
        &["Hub -> Router: holds", "Hub -> Router: tell Job"],
    );
    // `tests_only` has an actor, but nothing else that is not test-only, and
    // `other_framework` has none.
    assert_eq!(
        actor_paths(&output),
        [
            "Router",
            "declarations::Router",
            "renamed::Hub",
            "same_argument::Search",
            "same_name::Audit",
            "same_name::Source",
            "same_unresolved::Sink",
            "tests_only::Api",
        ]
    );
    assert_edges(&output, "tests_only", &[]);
}

#[test]
fn a_name_from_an_outside_glob_makes_no_actor() {
    let output = scan_fixture("declarations");
    // None of them is an actor, see the test above. `impl Message for Ping`
    // cannot be rsactor's.
    let unsure = |what: &str| {
        format!("`{what}` is not read: the name may come from a crate that is not scanned")
    };
    assert_eq!(
        declarations(&output),
        [
            unsure("impl Actor for .."),
            unsure("impl Message<Job> for .."),
            unsure("#[derive(Actor)]"),
            unsure("#[message_handlers]"),
            unsure("impl Actor for .."),
        ]
    );
}

#[test]
fn messages_that_differ_in_an_argument_stay_two() {
    let output = scan_fixture("declarations");
    let handled = |actor: &str| -> Vec<&str> {
        let found = output.actors().find(|a| short(&output, &a.id) == actor);
        let messages = found.expect("an actor").messages.iter();
        messages
            .map(|m| m.key.as_str().trim_start_matches("declarations::"))
            .collect()
    };
    assert_eq!(
        handled("same_argument::Search"),
        [
            "same_argument::Saved<declarations::same_argument::order::Model>",
            "same_argument::Saved<declarations::same_argument::user::Model>",
        ]
    );
    assert_edges(
        &output,
        "same_argument",
        &[
            "publish -> Search: tell Saved<order::Model>",
            "publish -> Search: tell Saved<user::Model>",
        ],
    );
    // Nothing tells whether these are one type.
    assert_eq!(handled("same_unresolved::Sink"), ["Event", "Event"]);
}

#[test]
fn a_bin_is_no_path_root() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/targets");
    let output = scan(&ScanInput {
        name: "targets".to_string(),
        targets: vec![
            spec("lib", "targets", &dir, "src/lib.rs"),
            spec("bin", "targets", &dir, "src/main.rs"),
            spec("bin", "server", &dir, "src/server.rs"),
        ],
        declarations: Vec::new(),
        base_dir: dir,
    });
    assert_eq!(
        edges(&output),
        [
            "client::go -> server::Acceptor: tell server::Conn",
            "outside::start -> external_actor:server::Hub: spawn",
            "run -> Router: tell Job",
        ]
    );
    assert!(output.report.entries.is_empty(), "{:#?}", output.report);
}
