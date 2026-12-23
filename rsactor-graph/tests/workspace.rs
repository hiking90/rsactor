// Copyright 2022 Jeff Kim <hiking90@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Package and dependency selection over the cargo workspace in
//! `tests/fixtures/workspace`.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use rsactor_graph::model;
use rsactor_graph::scan;
use rsactor_graph::workspace::{Selection, Workspace};

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/workspace")
}

fn scan_package(package: &str, example: Option<&str>) -> model::Output {
    let selection = Selection {
        manifest_path: Some(fixture().join("Cargo.toml")),
        package: Some(package.to_string()),
        example: example.map(str::to_string),
    };
    let workspace = Workspace::load(&selection).expect("cargo metadata");
    scan(&workspace.input(&selection).expect("scan input"))
}

fn node_ids(output: &model::Output) -> Vec<&str> {
    output.graph.nodes.iter().map(|n| n.id()).collect()
}

fn edges(output: &model::Output) -> Vec<(model::EdgeKind, &str, &str)> {
    let edges = output.graph.edges.iter();
    edges.map(|e| (e.kind, &*e.from, &*e.to)).collect()
}

/// Runs the binary with `dir` as the current directory.
fn run_in(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rsactor-graph"))
        .current_dir(dir)
        .args(args)
        .output()
        .expect("run rsactor-graph")
}

const ROUTER: &str = "actor:lib:router:router::Router";

#[test]
fn a_lib_with_explicit_crate_types_is_scanned() {
    assert_eq!(node_ids(&scan_package("router", None)), [ROUTER]);
}

#[test]
fn members_behind_a_member_are_declarations() {
    let output = scan_package("app", None);
    let front = "actor:lib:app:app::Front";
    // Neither the dev-dependency `mock` nor the build-dependency `codegen`.
    assert_eq!(node_ids(&output), [front, ROUTER]);
    assert_eq!(edges(&output), [(model::EdgeKind::Holds, front, ROUTER)]);
}

#[test]
fn dev_dependencies_are_linked_into_examples() {
    let output = scan_package("app", Some("demo"));
    let mock = "actor:lib:mock:mock::MockRouter";
    assert!(node_ids(&output).contains(&mock), "{output:#?}");
    assert!(edges(&output).contains(&(model::EdgeKind::Spawn, "external", mock)));
    // Of `facade` only the normal dependencies count.
    let ids = node_ids(&output);
    assert!(!ids.iter().any(|id| id.contains("codegen")), "{ids:?}");
}

#[test]
fn renamed_dependencies_resolve_to_their_crate() {
    let output = scan_package("renamed", None);
    let front = "actor:lib:renamed:renamed::Front";
    assert_eq!(node_ids(&output), [front, ROUTER]);
    assert_eq!(
        edges(&output),
        [
            (model::EdgeKind::Holds, front, ROUTER),
            (model::EdgeKind::Tell, front, ROUTER),
        ]
    );
    assert!(output.report.entries.is_empty(), "{:#?}", output.report);
}

#[test]
fn the_current_directory_selects_the_package() {
    let output = run_in(&fixture().join("router/src"), &["--format", "json"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("router::Router"));

    // No member there, and no root package either.
    let output = run_in(&fixture(), &["--format", "json"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("--package NAME"), "{stderr}");
}

/// The root of this workspace is a package too.
#[test]
fn a_member_directory_wins_over_the_root_package() {
    let output = run_in(Path::new(env!("CARGO_MANIFEST_DIR")), &[]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("no actor types found in the lib and bins of `rsactor-graph`"),
        "{stderr}"
    );
}

#[test]
fn a_package_that_only_uses_outside_actors_has_a_graph() {
    let output = run_in(&fixture().join("remote"), &["--format", "json"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    let json = String::from_utf8_lossy(&output.stdout);
    assert!(
        json.contains("external_actor:remote_actors::Router"),
        "{json}"
    );
}

#[test]
fn a_package_that_only_uses_handler_traits_has_a_graph() {
    let output = run_in(&fixture().join("notifier"), &["--format", "json"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    let json = String::from_utf8_lossy(&output.stdout);
    assert!(
        json.contains("handlers:TellHandler:notifier::Job"),
        "{json}"
    );
}

#[test]
fn a_reader_that_stops_early_is_not_an_error() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_rsactor-graph"))
        .current_dir(fixture().join("router"))
        .args(["--format", "json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run rsactor-graph");
    // Closed long before `cargo metadata` returns and anything is printed.
    drop(child.stdout.take());
    let output = child.wait_with_output().expect("wait for rsactor-graph");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
}

/// `rsactor-graph --bogus 2>&1 | true`: a panic would change the exit code.
#[test]
fn an_error_nobody_reads_keeps_its_exit_code() {
    for (arguments, code) in [(&["--bogus"][..], 2), (&["--focus", "Nope"], 1)] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_rsactor-graph"))
            .current_dir(fixture().join("remote"))
            .args(arguments)
            .stderr(Stdio::piped())
            .spawn()
            .expect("run rsactor-graph");
        drop(child.stderr.take());
        let status = child.wait().expect("wait for rsactor-graph");
        assert_eq!(status.code(), Some(code), "{arguments:?}");
    }
}

/// `false` in the place of `dot` fails without a word, like one that is killed.
#[cfg(unix)]
#[test]
fn a_dot_that_says_nothing_is_reported_with_its_status() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("failing_dot");
    std::fs::create_dir_all(&dir).expect("create the directory of `dot`");
    let dot = dir.join("dot");
    let _ = std::fs::remove_file(&dot);
    let mut known = ["/usr/bin/false", "/bin/false"].into_iter();
    let fails = known.find(|path| Path::new(path).exists());
    std::os::unix::fs::symlink(fails.expect("`false`"), &dot).expect("link `dot`");

    let path = std::env::var_os("PATH").unwrap_or_default();
    let dirs = std::iter::once(dir).chain(std::env::split_paths(&path));
    let output = Command::new(env!("CARGO_BIN_EXE_rsactor-graph"))
        .current_dir(fixture().join("router"))
        .args(["--format", "svg"])
        .env("PATH", std::env::join_paths(dirs).expect("a PATH"))
        .output()
        .expect("run rsactor-graph");
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.ends_with("`dot` failed: exit status: 1\n"),
        "{stderr}"
    );
}

/// The report is printed first. Not being able to must not cost the graph.
#[test]
fn a_report_nobody_reads_does_not_stop_the_graph() {
    // This package has a report entry; an empty report is not written at all.
    let mut child = Command::new(env!("CARGO_BIN_EXE_rsactor-graph"))
        .current_dir(fixture().join("remote"))
        .args(["--format", "json", "--report"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run rsactor-graph");
    drop(child.stderr.take());
    let output = child.wait_with_output().expect("wait for rsactor-graph");
    assert!(output.status.success(), "{:?}", output.status);
    let json = String::from_utf8_lossy(&output.stdout);
    assert!(
        json.contains("external_actor:remote_actors::Router"),
        "{json}"
    );
}
