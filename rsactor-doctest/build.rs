//! Writes `$OUT_DIR/pages.rs`: one empty module per Rust code block of the
//! book, `docs/` and `README.md`, with the block as the module's doctest.
//! A page that breaks a rule fails the build. See `README.md`.

#[path = "src/scan.rs"]
mod scan;

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// Pages not converted yet, one path per line. They are skipped.
const PENDING: &str = "rsactor-doctest/pending.txt";

/// The directory mdBook renders, and the page that lists its pages.
const BOOK: &str = "book/src";
const SUMMARY: &str = "book/src/SUMMARY.md";

fn main() {
    let manifest_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let root = manifest_dir.parent().unwrap();

    // Labels: paths from the repository root with `/`, sorted.
    let mut pages = vec!["README.md".to_string()];
    collect(root, "docs", false, &mut pages);
    collect(root, BOOK, true, &mut pages);
    pages.sort();
    for watched in ["README.md", "docs", BOOK, PENDING] {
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
    // The pages that the summary of the book links to.
    let mut listed = BTreeSet::new();
    for label in pages.iter().filter(|label| !pending.contains(*label)) {
        let text = read(root, label);
        let in_book = label.starts_with("book/");
        let dir = label.rsplit_once('/').map_or("", |(dir, _)| dir);
        let found = scan::scan(&text, in_book);

        for violation in found.violations {
            errors.push(format!("{label}:{}: {}", violation.line, violation.message));
        }
        if label == SUMMARY {
            listed.extend(
                found
                    .links
                    .iter()
                    .filter_map(|link| scan::link_path(dir, &link.dest)?.ok()),
            );
        }
        check_links(root, label, dir, &found.links, in_book, &mut errors);
        for include in found.includes {
            let included = scan::link_path(dir, &include.path).and_then(Result::ok);
            let source = included
                .as_deref()
                .ok_or_else(|| "the path leads out of the repository".to_string())
                .and_then(|path| {
                    println!("cargo:rerun-if-changed={}", root.join(path).display());
                    std::fs::read_to_string(root.join(path))
                        .map_err(|e| format!("cannot read the file: {e}"))
                });
            let problem = match (&source, &include.anchor) {
                (Err(problem), _) => Some(problem.clone()),
                (Ok(source), Some(anchor)) if !scan::has_anchor(source, anchor) => {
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
            // mdBook resolves the links of an included page from the page that
            // includes it. With a line range or an anchor only part of the page
            // is included; all of its links are checked all the same.
            if let (Ok(source), Some(included)) = (&source, &included) {
                if included.ends_with(".md") {
                    let at = format!("{label}:{}: {included}", include.line);
                    let links = scan::scan(source, true).links;
                    check_links(root, &at, dir, &links, true, &mut errors);
                }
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

    for label in &pages {
        if label.starts_with("book/") && label != SUMMARY && !listed.contains(label) {
            errors.push(format!(
                "{label}:1: `{SUMMARY}` has no link to this page, and mdBook renders only the \
                 pages listed there"
            ));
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

fn read(root: &Path, label: &str) -> String {
    let path = root.join(label);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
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

/// Reports the relative links among `links` whose target is missing. `dir` is
/// the directory they are resolved from, and `at` names the page in the
/// message. A page of the book can reach only files of the book: the rest of
/// the repository is not published with it.
fn check_links(
    root: &Path,
    at: &str,
    dir: &str,
    links: &[scan::Link],
    in_book: bool,
    errors: &mut Vec<String>,
) {
    for link in links {
        let problem = match scan::link_path(dir, &link.dest) {
            None => continue,
            Some(Err(problem)) => problem.to_string(),
            Some(Ok(path)) if in_book && !path.starts_with("book/src/") => format!(
                "leads to `{path}`, outside `{BOOK}`: mdBook publishes only that directory, so \
                 write the full URL"
            ),
            Some(Ok(path)) => match entry(root, &path) {
                None => format!("leads to `{path}`, which does not exist"),
                Some(Entry::Directory) if in_book => format!(
                    "leads to the directory `{path}`, which mdBook does not turn into a page"
                ),
                Some(_) => {
                    println!("cargo:rerun-if-changed={}", root.join(&path).display());
                    continue;
                }
            },
        };
        errors.push(format!(
            "{at}:{}: the link `{}` {problem}",
            link.line, link.dest
        ));
    }
}

enum Entry {
    File,
    Directory,
}

/// What `path`, written from the repository root, names. Each name is compared
/// with the directory's entries as written, also on a file system that ignores
/// case: a link that differs from the file name only in case works on macOS and
/// is broken on the Linux host that builds the book.
fn entry(root: &Path, path: &str) -> Option<Entry> {
    let mut at = root.to_path_buf();
    for name in path.split('/').filter(|name| !name.is_empty()) {
        let mut entries = std::fs::read_dir(&at).ok()?;
        if !entries.any(|entry| entry.is_ok_and(|entry| entry.file_name() == OsStr::new(name))) {
            return None;
        }
        at.push(name);
    }
    Some(if at.is_dir() {
        Entry::Directory
    } else {
        Entry::File
    })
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
