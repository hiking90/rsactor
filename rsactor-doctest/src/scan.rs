//! Reads one documentation page: turns its Rust code blocks into doctests and
//! checks the page against the rules in this crate's `README.md`.
//!
//! The build script compiles this file through `#[path]`. The library compiles
//! it only for the unit tests at the end.

use pulldown_cmark::{CodeBlockKind, Event, LinkType, Parser, Tag, TagEnd};

const SLOT: &str = "{block}";
const INCLUDE: &str = "{{#include";

/// What one page yields.
#[derive(Debug, Default)]
pub struct Scan {
    pub doctests: Vec<Doctest>,
    pub includes: Vec<Include>,
    pub links: Vec<Link>,
    pub requirements: Vec<Requirement>,
    pub violations: Vec<Violation>,
}

/// A Rust block as the text of one doctest.
#[derive(Debug)]
pub struct Doctest {
    /// Line of the opening fence, counted from 1.
    pub line: usize,
    /// Markdown for a `#[doc]` attribute: a single fenced block.
    pub doc: String,
}

/// An mdBook `{{#include}}` directive. Whether its target exists is for the
/// caller to check; this module does not touch the file system.
#[derive(Debug, PartialEq)]
pub struct Include {
    pub line: usize,
    /// As written: relative to the directory of the page.
    pub path: String,
    /// `None` for a whole file or a line range.
    pub anchor: Option<String>,
}

/// A link or an image. Whether its target exists is for the caller to check,
/// with [`link_path`].
#[derive(Debug, PartialEq)]
pub struct Link {
    pub line: usize,
    /// The destination as written, with its fragment.
    pub dest: String,
}

/// The version that a `toml` block asks of `rsactor`. Whether it is the
/// version of the workspace is for the caller to check.
#[derive(Debug, PartialEq)]
pub struct Requirement {
    pub line: usize,
    /// As written between the quotes, `0.18` for `rsactor = "0.18"`.
    pub version: String,
}

/// A broken rule.
#[derive(Debug, PartialEq)]
pub struct Violation {
    pub line: usize,
    pub message: String,
}

/// The lines a `<!-- doctest … -->` comment puts around each Rust block.
#[derive(Debug, Default, PartialEq)]
struct Context {
    before: Vec<String>,
    after: Vec<String>,
    /// The comment has a `{block}` line, so the block lands inside its code.
    wraps: bool,
}

#[derive(Debug, PartialEq)]
enum Comment {
    Context(Context),
    Ignore,
    Other,
}

/// Scans `text`. `in_book` says that mdBook renders the page; every other page
/// is one that GitHub shows as it is.
pub fn scan(text: &str, in_book: bool) -> Scan {
    let mut out = Scan::default();
    let line_of = |offset: usize| text[..offset].matches('\n').count() + 1;

    scan_includes(text, in_book, &mut out);

    let mut context = Context::default();
    let mut html: Option<String> = None;
    // End of the last `<!-- doctest-ignore: … -->` comment.
    let mut ignore_end: Option<usize> = None;
    // Start offset, info string and body of the fenced block being read.
    let mut block: Option<(usize, String, String)> = None;

    for (event, range) in Parser::new(text).into_offset_iter() {
        match event {
            Event::Start(Tag::HtmlBlock) => html = Some(String::new()),
            Event::Html(part) => {
                if let Some(html) = html.as_mut() {
                    html.push_str(&part);
                }
            }
            Event::End(TagEnd::HtmlBlock) => {
                match parse_comment(&html.take().unwrap_or_default()) {
                    Ok(Comment::Context(new)) => context = new,
                    Ok(Comment::Ignore) => ignore_end = Some(range.end),
                    Ok(Comment::Other) => {}
                    Err(message) => out.violations.push(Violation {
                        line: line_of(range.start),
                        message,
                    }),
                }
            }
            Event::InlineHtml(part) => {
                if !matches!(parse_comment(&part), Ok(Comment::Other)) {
                    out.violations.push(Violation {
                        line: line_of(range.start),
                        message: "a doctest comment must start on a line of its own".to_string(),
                    });
                }
            }
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) => {
                block = Some((range.start, info.to_string(), String::new()));
            }
            Event::Start(
                Tag::Link {
                    link_type,
                    dest_url,
                    ..
                }
                | Tag::Image {
                    link_type,
                    dest_url,
                    ..
                },
            ) => {
                // `<https://…>` and `<name@host>` cannot name a file.
                if !matches!(link_type, LinkType::Autolink | LinkType::Email) {
                    out.links.push(Link {
                        line: line_of(range.start),
                        dest: dest_url.to_string(),
                    });
                }
            }
            Event::Text(part) => {
                if let Some((_, _, body)) = block.as_mut() {
                    body.push_str(&part);
                }
            }
            Event::End(TagEnd::CodeBlock) => {
                // `None` for an indented block: it has no language, so it is not Rust.
                let Some((start, info, body)) = block.take() else {
                    continue;
                };
                let has_reason = ignore_end.is_some_and(|end| text[end..start].trim().is_empty());
                let fence = Fence {
                    line: line_of(start),
                    info: &info,
                    body: &body,
                    has_reason,
                };
                check_block(&fence, &context, in_book, &mut out);
            }
            _ => {}
        }
    }
    out.violations.sort_by_key(|v| v.line);
    out
}

struct Fence<'a> {
    line: usize,
    info: &'a str,
    body: &'a str,
    /// A `<!-- doctest-ignore: … -->` comment is directly above the fence.
    has_reason: bool,
}

fn check_block(fence: &Fence, context: &Context, in_book: bool, out: &mut Scan) {
    let line = fence.line;
    let mut violation = |line: usize, message: &str| {
        out.violations.push(Violation {
            line,
            message: message.to_string(),
        })
    };

    let tokens: Vec<&str> = fence
        .info
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|token| !token.is_empty())
        .collect();
    let Some(language) = tokens.first() else {
        // rustdoc and mdBook both take such a block for Rust.
        violation(
            line,
            "a fence without an info string: name the language, `text` for plain output",
        );
        return;
    };
    if *language == "toml" {
        for (index, text) in fence.body.lines().enumerate() {
            if let Some(version) = rsactor_requirement(text) {
                out.requirements.push(Requirement {
                    line: line + 1 + index,
                    version: version.to_string(),
                });
            }
        }
        return;
    }
    if *language == "rs" {
        // GitHub and mdBook show such a block as Rust.
        violation(
            line,
            "a `rs` fence: write the language as `rust`, a `rs` block is shown as Rust and is \
             not compiled here",
        );
        return;
    }
    if *language != "rust" {
        return;
    }
    let has = |name: &str| tokens[1..].contains(&name);

    if !in_book {
        for (index, text) in fence.body.lines().enumerate() {
            let text = text.trim_start();
            if text == "#" || text.starts_with("# ") {
                violation(
                    line + 1 + index,
                    "a line of a Rust block starts with `# `: GitHub shows rustdoc's hidden \
                     lines, and mdBook hides such a line even inside a string literal",
                );
            }
        }
    }

    let only_include = in_book && is_single_include(fence.body);
    if has("ignore") {
        if !only_include && !fence.has_reason {
            violation(
                line,
                "an ignored Rust block needs `<!-- doctest-ignore: reason -->` on the line above \
                 the fence, unless `{{#include}}` is all it holds",
            );
        }
        return;
    }
    if in_book && fence.body.contains(INCLUDE) {
        // On other pages `scan_includes` has reported the directive itself.
        violation(
            line,
            "a block with `{{#include}}` must be `rust,ignore`: includes are not expanded here",
        );
        return;
    }
    if context.wraps && !has("no_run") && !has("compile_fail") && has_main(fence.body) {
        violation(
            line,
            "this block has `fn main`, and the doctest context puts it inside another item, \
             where it never runs: end the context with `<!-- doctest -->` or mark the block \
             `no_run`",
        );
        return;
    }

    out.doctests.push(Doctest {
        line,
        doc: doctest(&tokens.join(","), fence.body, context),
    });
}

/// Finds the `{{#include}}` directives of the whole page, inside code blocks
/// or not: mdBook expands them before it reads the Markdown.
fn scan_includes(text: &str, in_book: bool, out: &mut Scan) {
    for (index, line) in text.lines().enumerate() {
        let mut rest = line;
        while let Some(at) = rest.find(INCLUDE) {
            let escaped = rest[..at].ends_with('\\');
            rest = &rest[at + INCLUDE.len()..];
            if escaped {
                continue;
            }
            let line = index + 1;
            let Some(end) = rest.find("}}") else {
                out.violations.push(Violation {
                    line,
                    message: "`{{#include` without a closing `}}` on the same line".to_string(),
                });
                break;
            };
            let spec = rest[..end].trim();
            rest = &rest[end..];
            if !in_book {
                out.violations.push(Violation {
                    line,
                    message: "`{{#include}}` outside the book: GitHub shows the directive as text"
                        .to_string(),
                });
                continue;
            }
            let (path, suffix) = match spec.split_once(':') {
                Some((path, suffix)) => (path, Some(suffix)),
                None => (spec, None),
            };
            // `2`, `2:`, `:9` and `2:9` select lines; anything else names an anchor.
            let anchor = suffix
                .filter(|s| !s.chars().all(|c| c.is_ascii_digit() || c == ':'))
                .map(str::to_string);
            out.includes.push(Include {
                line,
                path: path.to_string(),
                anchor,
            });
        }
    }
}

/// Whether `source` has the `ANCHOR: name` comment that
/// `{{#include file:name}}` refers to.
pub fn has_anchor(source: &str, name: &str) -> bool {
    source.lines().any(|line| {
        line.split("ANCHOR:").skip(1).any(|rest| {
            let rest = rest.trim_start();
            let end = rest
                .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'))
                .unwrap_or(rest.len());
            &rest[..end] == name
        })
    })
}

/// The file that the link destination `dest` names, as a path from the
/// repository root, for a page in the directory `dir` (itself such a path, `""`
/// for the root).
///
/// `None` when there is nothing to look up: the destination has a scheme
/// (`https:`, `mailto:`), or is only a fragment of the page itself. `Err` holds
/// what is wrong with a destination that cannot name a file of the repository.
pub fn link_path(dir: &str, dest: &str) -> Option<Result<String, &'static str>> {
    let end = dest.find(['#', '?']).unwrap_or(dest.len());
    let written = &dest[..end];
    if written.is_empty() || has_scheme(written) {
        return None;
    }
    if written.starts_with('/') {
        return Some(Err(
            "starts with `/`, which GitHub and mdBook resolve from different roots: write it \
             relative to the page",
        ));
    }
    let written = percent_decode(written);
    let mut parts: Vec<&str> = dir.split('/').filter(|part| !part.is_empty()).collect();
    for part in written.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return Some(Err("leads out of the repository"));
                }
            }
            name => parts.push(name),
        }
    }
    Some(Ok(parts.join("/")))
}

/// Whether `dest` starts with a URL scheme: a letter, then letters, digits,
/// `+`, `-` or `.`, then `:`.
fn has_scheme(dest: &str) -> bool {
    let Some((scheme, _)) = dest.split_once(':') else {
        return false;
    };
    scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// Replaces each `%XX` of `text` with the byte it stands for, as in
/// `Actor%20Lifecycle.png`.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = bytes.get(at + 1..at + 3).and_then(|hex| {
            let hex = std::str::from_utf8(hex).ok()?;
            u8::from_str_radix(hex, 16).ok()
        });
        match (bytes[at], hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                at += 3;
            }
            (byte, _) => {
                out.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The name of the module that carries the doctest of the block at `line`.
/// rustdoc reports a failure under this name.
pub fn module_name(label: &str, line: usize) -> String {
    let stem: String = label
        .strip_suffix(".md")
        .unwrap_or(label)
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    format!("{stem}__L{line}")
}

/// The version in a manifest line `rsactor = "…"` or
/// `rsactor = { version = "…", … }`, commented out or not. `None` for any
/// other line, and for a dependency without a version (`path`, `workspace`).
fn rsactor_requirement(line: &str) -> Option<&str> {
    let line = line.trim_start().trim_start_matches('#').trim_start();
    let value = line.strip_prefix("rsactor")?.trim_start();
    let value = value.strip_prefix('=')?.trim_start();
    let quoted = if value.starts_with('"') {
        value
    } else {
        let after = &value[value.find("version")? + "version".len()..];
        after.trim_start().strip_prefix('=')?.trim_start()
    };
    let rest = quoted.strip_prefix('"')?;
    Some(&rest[..rest.find('"')?])
}

/// Whether `line` holds nothing but the attribute `#[test]` or
/// `#[tokio::test]`, the second with or without arguments.
fn is_test_attribute(line: &str) -> bool {
    let line = line.trim();
    line == "#[test]"
        || line == "#[tokio::test]"
        || (line.starts_with("#[tokio::test(") && line.ends_with(")]"))
}

fn is_single_include(body: &str) -> bool {
    let body = body.trim();
    body.starts_with(INCLUDE) && body.ends_with("}}") && body.matches("{{").count() == 1
}

fn has_main(body: &str) -> bool {
    body.lines().any(|line| {
        let line = line.trim_start();
        !line.starts_with("//") && line.contains("fn main(")
    })
}

fn parse_comment(html: &str) -> Result<Comment, String> {
    let Some(rest) = html.trim().strip_prefix("<!--") else {
        return Ok(Comment::Other);
    };
    let Some(rest) = rest.trim_start_matches([' ', '\t']).strip_prefix("doctest") else {
        return Ok(Comment::Other);
    };
    if rest.starts_with(|c: char| c.is_alphanumeric() || c == '_') {
        return Ok(Comment::Other); // another word, as in `<!-- doctests … -->`
    }
    let inner = rest
        .strip_suffix("-->")
        .filter(|inner| !inner.contains("-->"))
        .ok_or("text follows the closing `-->` of a doctest comment")?;

    if let Some(directive) = inner.strip_prefix('-') {
        let reason = directive
            .strip_prefix("ignore:")
            .ok_or("unknown doctest comment: write `<!-- doctest-ignore: reason -->`")?;
        if reason.trim().is_empty() {
            return Err("`<!-- doctest-ignore: reason -->` needs the reason".to_string());
        }
        return Ok(Comment::Ignore);
    }

    let mut lines = inner.lines();
    if !lines.next().unwrap_or("").trim().is_empty() {
        return Err("a doctest context starts on the line after `<!-- doctest`".to_string());
    }
    let mut context = Context::default();
    for line in lines {
        if line.trim() == SLOT {
            if context.wraps {
                return Err("a doctest context has more than one `{block}` line".to_string());
            }
            context.wraps = true;
        } else if line.contains(SLOT) {
            return Err("`{block}` must be alone on its line".to_string());
        } else if context.wraps {
            context.after.push(line.to_string());
        } else {
            context.before.push(line.to_string());
        }
    }
    let last = if context.wraps {
        &mut context.after
    } else {
        &mut context.before
    };
    while last.last().is_some_and(|line| line.trim().is_empty()) {
        last.pop();
    }
    Ok(Comment::Context(context))
}

/// The block as rustdoc reads it: the body with the context around it as
/// hidden lines.
///
/// The body is unchanged but for its test attributes, which become comments.
/// A doctest is not built as a test, so rustc would remove a `#[test]`
/// function before checking a line of it; without the attribute the function
/// is compiled like any other, and is not called.
fn doctest(info: &str, body: &str, context: &Context) -> String {
    // Longer than any run of backticks that starts a line of the body.
    let longest = body
        .lines()
        .map(|line| line.trim_start().chars().take_while(|c| *c == '`').count())
        .max()
        .unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);

    let mut doc = format!("{fence}{info}\n");
    hide(&mut doc, &context.before);
    for line in body.split_inclusive('\n') {
        if is_test_attribute(line) {
            doc.push_str("// ");
        }
        doc.push_str(line);
    }
    if !body.is_empty() && !body.ends_with('\n') {
        doc.push('\n');
    }
    hide(&mut doc, &context.after);
    doc.push_str(&fence);
    doc.push('\n');
    doc
}

/// Appends `lines` as lines that rustdoc compiles and does not show.
fn hide(doc: &mut String, lines: &[String]) {
    for line in lines {
        if line.trim().is_empty() {
            doc.push_str("#\n");
        } else {
            doc.push_str("# ");
            doc.push_str(line);
            doc.push('\n');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn messages(scan: &Scan) -> Vec<(usize, &str)> {
        scan.violations
            .iter()
            .map(|v| (v.line, v.message.as_str()))
            .collect()
    }

    /// The line and the start of the message of the page's only violation.
    #[track_caller]
    fn assert_violation(text: &str, in_book: bool, line: usize, starts_with: &str) {
        let scan = scan(text, in_book);
        let found = messages(&scan);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, line, "{found:?}");
        assert!(found[0].1.starts_with(starts_with), "{found:?}");
        assert!(scan.doctests.is_empty());
    }

    #[test]
    fn a_rust_block_becomes_one_doctest_at_the_line_of_its_fence() {
        let scan = scan(
            "# Title\n\n```rust\nlet a = 1;\n```\n\n```rust,no_run\nlet b = 2;\n```\n",
            false,
        );
        assert!(scan.violations.is_empty());
        assert_eq!(scan.doctests.len(), 2);
        assert_eq!(scan.doctests[0].line, 3);
        assert_eq!(scan.doctests[0].doc, "```rust\nlet a = 1;\n```\n");
        assert_eq!(scan.doctests[1].line, 7);
        assert_eq!(scan.doctests[1].doc, "```rust,no_run\nlet b = 2;\n```\n");
    }

    #[test]
    fn other_languages_and_indented_blocks_are_not_doctests() {
        let scan = scan(
            "```toml\nrsactor = \"0.18\"\n```\n\n```text\n# output\n```\n\n    indented\n",
            false,
        );
        assert!(scan.violations.is_empty());
        assert!(scan.doctests.is_empty());
    }

    #[test]
    fn a_context_comment_surrounds_every_later_block_with_hidden_lines() {
        let text = "\
```rust
let before = 0;
```

<!-- doctest
use rsactor::ActorRef;

async fn example() {
{block}
}
-->

```rust
let a = 1;
```

Text.

```rust
let b = 2;
```
";
        let scan = scan(text, false);
        assert!(scan.violations.is_empty(), "{:?}", scan.violations);
        let docs: Vec<&str> = scan.doctests.iter().map(|d| d.doc.as_str()).collect();
        assert_eq!(
            docs,
            [
                "```rust\nlet before = 0;\n```\n",
                "```rust\n# use rsactor::ActorRef;\n#\n# async fn example() {\nlet a = 1;\n# }\n```\n",
                "```rust\n# use rsactor::ActorRef;\n#\n# async fn example() {\nlet b = 2;\n# }\n```\n",
            ]
        );
    }

    #[test]
    fn a_context_without_a_slot_goes_before_the_block() {
        let scan = scan(
            "<!-- doctest\nuse std::time::Duration;\n-->\n\n```rust\nfn main() {}\n```\n",
            false,
        );
        assert!(scan.violations.is_empty());
        assert_eq!(
            scan.doctests[0].doc,
            "```rust\n# use std::time::Duration;\nfn main() {}\n```\n"
        );
    }

    #[test]
    fn a_later_comment_replaces_the_context_and_an_empty_one_ends_it() {
        let text = "\
<!-- doctest
struct A;
-->

<!-- doctest
struct B;
-->

```rust
let _ = B;
```

<!-- doctest -->

```rust
fn main() {}
```
";
        let scan = scan(text, false);
        assert!(scan.violations.is_empty());
        assert_eq!(
            scan.doctests[0].doc,
            "```rust\n# struct B;\nlet _ = B;\n```\n"
        );
        assert_eq!(scan.doctests[1].doc, "```rust\nfn main() {}\n```\n");
    }

    #[test]
    fn a_context_line_that_is_an_attribute_stays_an_attribute() {
        let scan = scan(
            "<!-- doctest\n#[derive(Debug)]\n    struct A;\n-->\n\n```rust\nlet _ = A;\n```\n",
            true,
        );
        // rustdoc strips `# ` from a hidden line and compiles the rest.
        assert_eq!(
            scan.doctests[0].doc,
            "```rust\n# #[derive(Debug)]\n#     struct A;\nlet _ = A;\n```\n"
        );
    }

    #[test]
    fn malformed_doctest_comments_are_reported() {
        let block = "\n\n```rust\nlet a = 1;\n```\n";
        for (comment, message) in [
            ("<!-- doctest use a::B; -->", "a doctest context starts"),
            (
                "<!-- doctest\n{block}\n{block}\n-->",
                "a doctest context has more than one",
            ),
            ("<!-- doctest\nf({block});\n-->", "`{block}` must be alone"),
            ("<!-- doctest --> text", "text follows the closing"),
            ("<!-- doctest-ignore -->", "unknown doctest comment"),
            ("<!-- doctest-skip: why -->", "unknown doctest comment"),
            (
                "<!-- doctest-ignore: -->",
                "`<!-- doctest-ignore: reason -->` needs",
            ),
        ] {
            let scan = scan(&format!("{comment}{block}"), false);
            let found = messages(&scan);
            assert_eq!(found.len(), 1, "{comment}: {found:?}");
            assert_eq!(found[0].0, 1, "{comment}");
            assert!(found[0].1.starts_with(message), "{comment}: {found:?}");
        }
    }

    #[test]
    fn a_doctest_comment_inside_a_paragraph_is_reported() {
        assert_violation(
            "Text <!-- doctest-ignore: why --> more.\n",
            false,
            1,
            "a doctest comment must start on a line of its own",
        );
    }

    #[test]
    fn other_html_comments_are_left_alone() {
        let scan = scan(
            "<!-- doctests are compiled -->\n\n<!-- filepath: x -->\n\nText <!-- note -->.\n",
            false,
        );
        assert!(scan.violations.is_empty(), "{:?}", scan.violations);
    }

    #[test]
    fn r1_a_fence_without_an_info_string_is_reported() {
        assert_violation(
            "Text\n\n```\noutput\n```\n",
            true,
            3,
            "a fence without an info string",
        );
    }

    #[test]
    fn r1_a_rs_fence_is_a_violation() {
        assert_violation("Text\n\n```rs\nlet a = 1;\n```\n", false, 3, "a `rs` fence");
        assert_violation("```rs,no_run\nlet a = 1;\n```\n", true, 1, "a `rs` fence");
    }

    #[test]
    fn r2_an_ignored_block_needs_a_reason_directly_above_it() {
        let ignored = "```rust,ignore\nlet a = b;\n```\n";
        assert_violation(ignored, false, 1, "an ignored Rust block needs");
        assert_violation(
            &format!("<!-- doctest-ignore: needs a crate -->\n\nText.\n\n{ignored}"),
            false,
            5,
            "an ignored Rust block needs",
        );

        for text in [
            format!("<!-- doctest-ignore: needs a crate -->\n{ignored}"),
            format!("<!-- doctest-ignore: needs a crate -->\n\n{ignored}"),
        ] {
            let scan = scan(&text, false);
            assert!(scan.violations.is_empty(), "{:?}", scan.violations);
            assert!(scan.doctests.is_empty());
        }
    }

    #[test]
    fn r2_a_reason_covers_only_the_block_below_it() {
        let text = "\
<!-- doctest-ignore: needs a crate -->
```rust,ignore
let a = b;
```

```rust,ignore
let c = d;
```
";
        assert_violation(text, false, 6, "an ignored Rust block needs");
    }

    #[test]
    fn r2_an_include_block_of_the_book_needs_no_reason() {
        let text = "```rust,ignore\n{{#include ../../../examples/basic.rs}}\n```\n";
        let scan = scan(text, true);
        assert!(scan.violations.is_empty(), "{:?}", scan.violations);
        assert!(scan.doctests.is_empty());
        assert_eq!(
            scan.includes,
            [Include {
                line: 2,
                path: "../../../examples/basic.rs".to_string(),
                anchor: None,
            }]
        );
    }

    #[test]
    fn r3_includes_are_found_with_their_anchor() {
        let text = "\
{{#include a.md}}
{{#include b.rs:setup}} and {{#include c.rs:2:9}}
{{#include d.rs:5}} {{#include e.rs::7}} {{#include f.rs:3:}}
\\{{#include escaped.rs}}
";
        let scan = scan(text, true);
        assert!(scan.violations.is_empty(), "{:?}", scan.violations);
        let found: Vec<(usize, &str, Option<&str>)> = scan
            .includes
            .iter()
            .map(|i| (i.line, i.path.as_str(), i.anchor.as_deref()))
            .collect();
        assert_eq!(
            found,
            [
                (1, "a.md", None),
                (2, "b.rs", Some("setup")),
                (2, "c.rs", None),
                (3, "d.rs", None),
                (3, "e.rs", None),
                (3, "f.rs", None),
            ]
        );
    }

    #[test]
    fn r3_an_include_outside_the_book_or_unterminated_is_reported() {
        assert_violation(
            "Text\n\n{{#include a.md}}\n",
            false,
            3,
            "`{{#include}}` outside the book",
        );
        assert_violation("{{#include a.md\n", true, 1, "`{{#include` without");
    }

    #[test]
    fn r3_an_include_in_a_compiled_block_is_reported() {
        assert_violation(
            "```rust\n{{#include a.rs}}\n```\n",
            true,
            1,
            "a block with `{{#include}}` must be `rust,ignore`",
        );
    }

    #[test]
    fn r3_anchor_names_match_whole_names() {
        let source = "// ANCHOR: setup\nlet a = 1;\n// ANCHOR_END: setup\n// ANCHOR:tight-1\n";
        assert!(has_anchor(source, "setup"));
        assert!(has_anchor(source, "tight-1"));
        assert!(!has_anchor(source, "set"));
        assert!(!has_anchor(source, "tight"));
        assert!(!has_anchor("// ANCHOR_END: only_end\n", "only_end"));
    }

    #[test]
    fn r4_hidden_lines_are_reported_outside_the_book_only() {
        let text = "Text\n\n```rust\n# use a::B;\nlet s = r#\"\n  # HELP x\n#\n\"#;\n#[derive(Debug)]\nstruct A;\n```\n";
        let outside = scan(text, false);
        let lines: Vec<usize> = outside.violations.iter().map(|v| v.line).collect();
        assert_eq!(lines, [4, 6, 7]);
        assert!(outside.violations.iter().all(|v| v
            .message
            .starts_with("a line of a Rust block starts with `# `")));

        let inside = scan(text, true);
        assert!(inside.violations.is_empty());
        assert_eq!(inside.doctests.len(), 1);
    }

    #[test]
    fn r4_applies_to_an_ignored_block_too() {
        let text = "<!-- doctest-ignore: why -->\n```rust,ignore\n# hidden\n```\n";
        assert_violation(text, false, 3, "a line of a Rust block starts with `# `");
    }

    #[test]
    fn a_program_inside_a_wrapping_context_is_reported() {
        let context = "<!-- doctest\nasync fn example() {\n{block}\n}\n-->\n\n";
        let program = "#[tokio::main]\nasync fn main() {}\n";
        assert_violation(
            &format!("{context}```rust\n{program}```\n"),
            false,
            7,
            "this block has `fn main`",
        );

        // Compiled but not run: where `main` ends up makes no difference.
        let scan = scan(&format!("{context}```rust,no_run\n{program}```\n"), false);
        assert!(scan.violations.is_empty());
        assert_eq!(scan.doctests.len(), 1);
    }

    #[test]
    fn the_generated_fence_is_longer_than_a_fence_in_the_body() {
        let scan = scan("````rust\nlet s = \"\n```\n\";\n````\n", true);
        assert!(scan.violations.is_empty());
        assert_eq!(
            scan.doctests[0].doc,
            "````rust\nlet s = \"\n```\n\";\n````\n"
        );
    }

    #[test]
    fn a_block_inside_a_list_item_keeps_its_line_and_loses_its_indentation() {
        let scan = scan("- item\n\n  ```rust\n  let a = 1;\n  ```\n", false);
        assert_eq!(scan.doctests[0].line, 3);
        assert_eq!(scan.doctests[0].doc, "```rust\nlet a = 1;\n```\n");
    }

    #[test]
    fn test_attributes_become_comments_so_that_the_function_is_compiled() {
        let text = "\
```rust
#[tokio::test]
async fn a() {}

mod tests {
    #[test]
    fn b() {}

    #[tokio::test(flavor = \"multi_thread\")]
    async fn c() {}
}
```
";
        let scan = scan(text, false);
        assert!(scan.violations.is_empty(), "{:?}", scan.violations);
        assert_eq!(
            scan.doctests[0].doc,
            "\
```rust
// #[tokio::test]
async fn a() {}

mod tests {
//     #[test]
    fn b() {}

//     #[tokio::test(flavor = \"multi_thread\")]
    async fn c() {}
}
```
"
        );
    }

    #[test]
    fn other_attributes_and_lines_that_mention_a_test_attribute_are_kept() {
        let body = "#[derive(Debug)]\nstruct A; // not #[test]\n#[cfg(test)]\nmod t {}\n";
        let scan = scan(&format!("```rust\n{body}```\n"), false);
        assert_eq!(scan.doctests[0].doc, format!("```rust\n{body}```\n"));
    }

    #[test]
    fn the_versions_of_rsactor_are_collected_from_toml_blocks() {
        let text = "\
```toml
[dependencies]
rsactor = \"0.18\"  # the latest
# rsactor = { version = \"0.17\", features = [\"tracing\"] }
rsactor = { features = [\"metrics\"], version = \"0.16.1\" }
rsactor = { path = \"..\" }
rsactor.workspace = true
rsactor-derive = \"0.12\"
tokio = { version = \"1\" }
```

```text
rsactor = \"0.1\"
```
";
        let scan = scan(text, false);
        assert!(scan.violations.is_empty(), "{:?}", scan.violations);
        let found: Vec<(usize, &str)> = scan
            .requirements
            .iter()
            .map(|r| (r.line, r.version.as_str()))
            .collect();
        assert_eq!(found, [(3, "0.18"), (4, "0.17"), (5, "0.16.1")]);
    }

    #[test]
    fn links_and_images_are_collected_with_their_line() {
        let text = "\
See [the guide](guide.md#setup) and ![a figure](img/a%20b.png).

[site](https://example.com/x.md), <https://example.com>, [top](#title),
[ref][r].

```text
[not a link](in-code.md)
```

[r]: ../other.md
";
        let scan = scan(text, true);
        assert!(scan.violations.is_empty(), "{:?}", scan.violations);
        let found: Vec<(usize, &str)> = scan
            .links
            .iter()
            .map(|l| (l.line, l.dest.as_str()))
            .collect();
        assert_eq!(
            found,
            [
                (1, "guide.md#setup"),
                (1, "img/a%20b.png"),
                (3, "https://example.com/x.md"),
                (3, "#title"),
                (4, "../other.md"),
            ]
        );
    }

    #[test]
    fn a_relative_destination_becomes_a_path_from_the_root() {
        let path = |dir, dest| link_path(dir, dest).map(|path| path.map_err(|_| ()));
        let ok = |path: &str| Some(Ok(path.to_string()));

        assert_eq!(path("docs", "FAQ.md"), ok("docs/FAQ.md"));
        assert_eq!(path("docs", "./FAQ.md#q1"), ok("docs/FAQ.md"));
        assert_eq!(path("docs", "../examples/"), ok("examples"));
        assert_eq!(path("docs", "a%20b.png"), ok("docs/a b.png"));
        assert_eq!(path("", "./docs/FAQ.md"), ok("docs/FAQ.md"));
        assert_eq!(
            path("book/src/guides", "../../../docs/FAQ.md"),
            ok("docs/FAQ.md")
        );
        assert_eq!(path("book/src/guides", "tracing.md?x=1#y"), {
            ok("book/src/guides/tracing.md")
        });
        // The root itself.
        assert_eq!(path("docs", ".."), ok(""));

        assert_eq!(path("docs", "../../outside.md"), Some(Err(())));
        assert_eq!(path("docs", "/docs/FAQ.md"), Some(Err(())));
    }

    #[test]
    fn a_destination_with_a_scheme_or_only_a_fragment_is_not_a_path() {
        for dest in [
            "https://example.com/a.md",
            "mailto:someone@example.com",
            "#section",
            "",
            "?query",
        ] {
            assert_eq!(link_path("docs", dest), None, "{dest}");
        }
        // A colon after the first `/` is part of a file name.
        assert!(link_path("docs", "a/b:c.md").is_some());
    }

    #[test]
    fn module_names_carry_the_page_and_the_line() {
        assert_eq!(module_name("docs/metrics.md", 64), "docs_metrics__L64");
        assert_eq!(
            module_name("book/src/advanced/dead_letters.md", 7),
            "book_src_advanced_dead_letters__L7"
        );
        assert_eq!(module_name("README.md", 97), "README__L97");
    }
}
