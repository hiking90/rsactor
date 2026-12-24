# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Development Commands

### Testing
- `cargo test` - Run all tests (unit and integration)
- `cargo test --all-features` - Run tests with all features enabled
- `cargo test --example <name>` - Test a specific example
- `cargo run --example <name> --features tracing` - Run example with tracing enabled
- `cargo test -p rsactor-doctest` - Compile the Rust code blocks of `book/src`, `docs/` and `README.md` as doctests and check those pages against the rules in `rsactor-doctest/README.md`. Run it after changing one of those pages or the public API. A failure named `pages::docs_metrics__L64` is the block whose fence opens at line 64 of `docs/metrics.md`. A block that shows only a few lines gets its imports, types and async context from a `<!-- doctest … -->` comment above it: the comment's code surrounds every later Rust block of the page, with the block at the line that holds only `{block}`. `rust,ignore` needs `<!-- doctest-ignore: reason -->` on the line above the fence. A `toml` block must name the workspace's `MAJOR.MINOR` as the `rsactor` version, so a version bump changes those lines in the same commit. A relative link must lead to an existing file; a book page links only inside `book/src` (the rest of the repository as a full URL), and a `docs/` page that the book includes through `book/src/guides/` is checked from that directory as well. A new page under `book/src` needs an entry in `book/src/SUMMARY.md`

### Code Quality
- `cargo fmt` - Format all code
- `cargo fmt --check` - Check formatting without modifying files (CI validation)
- `cargo clippy --all-targets --all-features -- -D warnings` - Lint with clippy (CI configuration)
- `cargo check --all-features` - Type check without building

**Before committing:** Always run `cargo fmt` and `cargo clippy --all-targets --all-features -- -D warnings` to ensure CI passes.

The root manifest is a package without `default-members`, so the commands above cover only `rsactor`. For the graph tool also run `cargo clippy -p rsactor-graph --all-targets -- -D warnings` and `cargo test -p rsactor-graph`. Its example snapshots are regenerated with `RSACTOR_GRAPH_BLESS=1 cargo test -p rsactor-graph --test examples`; review the diff before committing. A change to the rsactor API (send methods, spawn functions, handler traits, public names) may need the matching lists in `rsactor-graph/src/calls.rs` and `rsactor-graph/src/resolve.rs` updated. The doctest harness has its own lint step as well: `cargo clippy -p rsactor-doctest --all-targets -- -D warnings`.

### Building and Examples
- `cargo build --all-features` - Build with all features
- `cargo run --example <name>` - Run a specific example (see examples/ directory)
- `cargo doc --no-deps --all-features` - Build documentation

### Security and Dependencies
- `cargo audit` - Run security audit (requires cargo-audit installation)
- `cargo update` - Resolves against the workspace MSRV: `.cargo/config.toml` enables MSRV-aware resolution, so dependency versions requiring a newer compiler than `rust-version` are not selected (needs cargo 1.84+, which every toolchain at or above the MSRV satisfies)
- A change to a dependency requirement is checked by the two `Minimal Versions` CI jobs. To reproduce the test job: `cargo +nightly generate-lockfile -Z direct-minimal-versions`, then `cargo test --locked -p rsactor -p rsactor-derive --all-features`, then `git checkout Cargo.lock`. A dev-dependency requirement must stay resolvable together with the `tokio` minimum (`tokio-stream` 0.1.19 and later need `tokio` 1.38)

## Repository Architecture

### Core Actor Framework (src/)
- `lib.rs` - Main library entry point, core actor system, spawn functions
- `actor.rs` - Actor trait definition and lifecycle management
- `actor_ref.rs` - ActorRef and ActorWeak for actor communication
- `actor_result.rs` - ActorResult enum for lifecycle outcomes
- `error.rs` - Error types used throughout the framework

### Derive Macros (rsactor-derive/)
- Procedural macro crate providing `#[derive(Actor)]` and `#[message_handlers]` attributes
- Separate crate to isolate proc-macro dependencies

### Topology Graph Tool (rsactor-graph/)
- CLI that parses an rsactor application with `syn` (no type inference) and draws its actors, handled messages, holds, spawn and send edges as JSON, DOT or SVG (SVG through the external Graphviz `dot`)
- Not a dependency of `rsactor`; `publish = false`. Usage and output conventions are in `rsactor-graph/README.md`
- `tests/fixtures/` holds scanner input that is never compiled

### Documentation Doctest Harness (rsactor-doctest/)
- `build.rs` reads `book/src/**/*.md`, `docs/*.md` and `README.md` and writes one module per Rust code block, with the block as the module's doctest; `src/scan.rs` is the page reader and holds the unit tests
- Not a dependency of `rsactor`; `publish = false`. Every crate a code block may use is one of its dev-dependencies
- The context comment syntax and the page rules are in `rsactor-doctest/README.md`

### Key Design Patterns

#### Message Handling
Two approaches supported:
1. **Recommended**: `#[message_handlers]` macro with `#[handler]` method attributes
2. **Manual**: Implement `Message<T>` trait directly (for advanced use cases)

#### Actor Creation
Two patterns:
1. **Simple**: `#[derive(Actor)]` for basic actors without complex initialization
2. **Manual**: Implement `Actor` trait with custom `on_start` logic

#### Type Safety System
- `ActorRef<T>` provides compile-time type safety (primary usage)
- `ActorControl` trait provides type-erased lifecycle management for heterogeneous collections
- Handler traits (`TellHandler`, `AskHandler`) enable type-erased message sending
- Generic actors fully supported with proper trait bounds

### Testing Strategy
- Integration tests in `tests/` directory cover various scenarios
- Examples serve as both documentation and integration tests
- CI runs all examples automatically to verify functionality
- Both unit testing and actor lifecycle testing patterns supported

### Feature Flags
- `tracing` - Enables `#[tracing::instrument]` spans (logging via `tracing` crate is always available)
- `log` - Enables tracing's `log` bridge (`tracing/log`): rsactor's `tracing` events reach a `log` logger as long as no `tracing` dispatcher has been set in the process
- `metrics` - Actor performance metrics (message count, processing time, etc.)
- `test-utils` - Testing utilities including dead letter counter
- `deadlock-detection` - Runtime deadlock detection for `ask` cycles (panics on detection)
- All examples conditionally support tracing when feature is enabled

### Actor Lifecycle
1. **Creation**: `spawn()` calls `Actor::on_start()`
2. **Idle**: `on_idle()` is called for each event from a `Stream` registered via `ActorRef::subscribe_idle`. It runs in the actor's own loop, never at the same time as a message handler, and a waiting message is handled before a waiting idle event. Opt-in: enable the idle channel with `SpawnOptions::with_idle()`. (Replaced the removed `on_run()` in 0.16.0.)
3. **Termination**: `on_stop()` called during graceful/immediate shutdown
4. **Result**: `ActorResult` enum indicates completion or failure with detailed phase information

### Cross-Platform Support
- Workspace supports multiple platforms (Linux, Windows, macOS)
- Android cross-compilation tested in CI
- MSRV: Rust 1.85.0+

### Documentation
- Extensive inline documentation with examples
- FAQ.md covers common usage patterns and advanced scenarios
- Examples demonstrate various actor patterns and use cases