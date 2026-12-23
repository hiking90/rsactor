//! Writes `$OUT_DIR/pages.rs`: one empty module per Rust code block of the
//! book, `docs/` and `README.md`, with the block as the module's doctest.
//! A page that breaks a rule fails the build. See `README.md`.

#[path = "src/scan.rs"]
mod scan;

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// Pages not converted yet, one path per line. They are skipped.
const PENDING: &str = "rsactor-doctest/pending.txt";

fn main() {
    let manifest_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let root = manifest_dir.parent().unwrap();

    // Labels: paths from the repository root with `/`, sorted.
    let mut pages = vec!["README.md".to_string()];
    collect(root, "docs", false, &mut pages);
    collect(root, "book/src", true, &mut pages);
    pages.sort();
    for watched in ["README.md", "docs", "book/src", PENDING] {
        println!("cargo:rerun-if-changed={}", root.join(watched).display());
    }

    // This package takes its version from the workspace, as `rsactor` does.
    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    let major_minor = format!(
        "{}.{}",
        std::env::var("CARGO_PKG_VERSION_MAJOR").unwrap(),
        std::env::var("CARGO_PKG_VERSION_MINOR").unwrap()
    );

    let mut errors = Vec::new();
    let pending = pending(root, &pages, &mut errors);

    let mut code = String::new();
    let mut names = BTreeSet::new();
    for label in pages.iter().filter(|label| !pending.contains(*label)) {
        let path = root.join(label);
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
        let found = scan::scan(&text, label.starts_with("book/"));

        for violation in found.violations {
            errors.push(format!("{label}:{}: {}", violation.line, violation.message));
        }
        for include in found.includes {
            let target = path.parent().unwrap().join(&include.path);
            println!("cargo:rerun-if-changed={}", target.display());
            let problem = match (std::fs::read_to_string(&target), &include.anchor) {
                (Err(e), _) => Some(format!("cannot read the file: {e}")),
                (Ok(source), Some(anchor)) if !scan::has_anchor(&source, anchor) => {
                    Some(format!("the file has no `ANCHOR: {anchor}`"))
                }
                _ => None,
            };
            if let Some(problem) = problem {
                errors.push(format!(
                    "{label}:{}: `{{{{#include {}}}}}`: {problem}",
                    include.line, include.path
                ));
            }
        }
        for requirement in found.requirements {
            if requirement.version != major_minor {
                errors.push(format!(
                    "{label}:{}: `rsactor = \"{}\"`: the workspace is at {version}, so a page \
                     asks for \"{major_minor}\"",
                    requirement.line, requirement.version
                ));
            }
        }
        for doctest in found.doctests {
            let name = scan::module_name(label, doctest.line);
            if !names.insert(name.clone()) {
                errors.push(format!(
                    "{label}:{}: the module name `{name}` is taken by a block of another page",
                    doctest.line
                ));
            }
            writeln!(code, "#[doc = {:?}]\npub mod {name} {{}}", doctest.doc).unwrap();
        }
    }

    if !errors.is_empty() {
        for error in &errors {
            eprintln!("{error}");
        }
        eprintln!("\n{} problem(s) in the documentation pages", errors.len());
        std::process::exit(1);
    }
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("pages.rs");
    std::fs::write(&out, code).unwrap_or_else(|e| panic!("cannot write {}: {e}", out.display()));
}

/// Adds the `.md` files of `root/dir` to `pages`, as labels.
fn collect(root: &Path, dir: &str, recursive: bool, pages: &mut Vec<String>) {
    let path = root.join(dir);
    let entries =
        std::fs::read_dir(&path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    for entry in entries {
        let entry = entry.unwrap();
        let label = format!("{dir}/{}", entry.file_name().to_string_lossy());
        if entry.path().is_dir() {
            if recursive {
                collect(root, &label, true, pages);
            }
        } else if label.ends_with(".md") {
            pages.push(label);
        }
    }
}

/// Reads the pending list. An entry that is not a page is an error, so the
/// list cannot keep a page that was renamed or removed.
fn pending(root: &Path, pages: &[String], errors: &mut Vec<String>) -> BTreeSet<String> {
    let mut pending = BTreeSet::new();
    // The file is removed once every page is converted.
    let Ok(text) = std::fs::read_to_string(root.join(PENDING)) else {
        return pending;
    };
    for (index, line) in text.lines().enumerate() {
        let entry = line.trim();
        if entry.is_empty() || entry.starts_with('#') {
            continue;
        }
        if !pages.iter().any(|page| page == entry) {
            errors.push(format!("{PENDING}:{}: `{entry}` is not a page", index + 1));
        } else if !pending.insert(entry.to_string()) {
            errors.push(format!(
                "{PENDING}:{}: `{entry}` is listed twice",
                index + 1
            ));
        }
    }
    pending
}
