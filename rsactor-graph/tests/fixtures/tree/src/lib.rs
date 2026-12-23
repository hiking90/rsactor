// Fixture: where module files are looked for. Not compiled.

// The file is loaded like a `mod.rs`: `mod nested;` in it is `custom/nested.rs`.
#[path = "custom/extra.rs"]
mod extra;

// `#![cfg(test)]` at the top of the file.
mod probe;

// `async.rs`
mod r#async;

// One file. Only its visibility depends on the feature.
#[cfg(feature = "unstable")]
pub mod shown;
#[cfg(not(feature = "unstable"))]
mod shown;

// An inline module in a file that is not a `mod.rs`.
mod plain;
