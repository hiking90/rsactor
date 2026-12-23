# rsactor-doctest

Compiles the Rust code blocks of `book/src/**/*.md`, `docs/*.md` and the root
`README.md` as rustdoc doctests, so that a page which no longer matches the API
fails CI. It also fails the build when a page breaks one of the rules below.

The crate is not published and nothing depends on it. `build.rs` reads the
pages and writes one empty module per code block, with the block as the
module's documentation; `src/scan.rs` is the page reader and has the unit
tests.

## Running

```bash
cargo test -p rsactor-doctest
```

The root manifest has no `default-members`, so a plain `cargo test` does not
run it.

A block tagged `rust` is compiled and run, as rustdoc does with any doctest: a
block without `fn main` is the body of one. `rust,no_run` is compiled only. Use
`no_run` for a program that waits for input or takes more than about a second.

A failure is reported under the name of the block's module:

```text
pages::docs_metrics__L64
```

That is the block whose fence opens at line 64 of `docs/metrics.md`. The line
numbers inside the compiler's message count from the top of the doctest, which
starts with the lines of the context comment.

## Giving a block its context

Most blocks show a few lines, not a program. The names and the async context
they need come from an HTML comment, which neither GitHub nor mdBook displays:

````markdown
<!-- doctest
use rsactor::{message_handlers, Actor, ActorRef};

#[derive(Actor)]
struct MyActor;
struct Work;

#[message_handlers]
impl MyActor {
    #[handler]
    async fn handle_work(&mut self, _msg: Work, _ctx: &ActorRef<Self>) {}
}

async fn example(actor_ref: ActorRef<MyActor>) -> rsactor::Result<()> {
{block}
Ok(())
}
-->

```rust
actor_ref.tell(Work).await?;
```
````

- The comment applies to every Rust block after it on the page. The next
  `<!-- doctest` comment replaces it, and `<!-- doctest -->` ends it.
- The line that holds only `{block}` is where the block goes. Without such a
  line the block follows the comment's code.
- The comment's lines reach rustdoc as hidden lines (`# …`); the block itself
  is unchanged, with the one exception below.
- Nothing calls a function the comment defines, so a block placed inside one is
  compiled and not run.
- A page of the book may use rustdoc's hidden lines directly, since mdBook
  hides them. `docs/` and `README.md` may not (rule 4).

### Test functions

A line of a block that holds only `#[test]` or `#[tokio::test]`, with or
without arguments, reaches rustdoc as a comment. A doctest is not built as a
test, so rustc would remove the function below such an attribute before
checking any of it. Without the attribute the function is compiled like any
other; it is not called, so its assertions do not run.

## Rules

`build.rs` reports every broken rule as `page:line: message` and fails.

1. Every fence has an info string. rustdoc and mdBook take a fence without one
   for Rust; plain output is `text`.
2. A `rust,ignore` block has `<!-- doctest-ignore: reason -->` on the line
   above its fence. A block of the book that holds nothing but an
   `{{#include}}` needs none: the included file is compiled where it lives.
3. The file of an `{{#include path}}` exists, and so does the anchor of
   `{{#include path:anchor}}`. mdBook only logs a missing file and exits with
   success. Includes are for the book: on another page GitHub shows the
   directive as text. A block with an include is `rust,ignore`, because the
   harness does not expand it.
4. In `docs/` and `README.md`, no line of a Rust block starts with `# `. GitHub
   shows rustdoc's hidden lines, and mdBook hides such a line even inside a
   string literal.
5. A block with `fn main` is not placed inside a context comment's code, where
   it would compile and never run. End the context with `<!-- doctest -->`
   first, or mark the block `no_run`.
6. In a `toml` block, a line `rsactor = "…"` or `rsactor = { version = "…" }`
   names the workspace's version as `MAJOR.MINOR`, also when the line is
   commented out. A change of the workspace version therefore changes these
   lines in the same commit.
7. A relative link or image leads to a file that exists, with the file name
   spelled as on disk: a link that differs only in case works on macOS and is
   broken on the Linux host that builds the book. In `docs/` and `README.md`
   the target may also be a directory, which GitHub shows as a listing.
   - A link of a book page stays inside `book/src` and names a file, not a
     directory. mdBook publishes only that directory, so a link to the rest of
     the repository is written as a full URL.
   - A page that the book shows through `{{#include page.md}}` has its links
     checked a second time from the including page's directory, which is where
     mdBook resolves them. A link of a `docs/` page therefore has to work from
     both places, or be a full URL. The message names both pages:
     `book/src/guides/metrics.md:1: docs/metrics.md:40: the link …`.
   - A link that starts with `/` is an error: GitHub and mdBook resolve it
     from different roots.
   - Not checked: a link with a scheme (`https:`, `mailto:`), the fragment
     after `#`, an autolink (`<https://…>`), and a link written as an HTML tag.
8. Every `.md` file under `book/src` is linked from `book/src/SUMMARY.md`.
   mdBook renders only the pages listed there and says nothing about the rest.

## `pending.txt`

The pages listed in `pending.txt` are skipped: no rule is checked and no block
is compiled. They are the pages that were not converted when the harness was
added. Remove a page from the list in the change that converts it; the file
goes away with the last one. An entry that is not a page fails the build.
