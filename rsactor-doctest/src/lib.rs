//! Compiles the Rust code blocks of the rsactor book, `docs/` and `README.md`
//! as doctests. The build script writes one module per block; this library
//! has nothing else. Usage is in this crate's `README.md`.

/// One module per code block, named `<page>__L<line of the opening fence>`.
#[cfg(doctest)]
#[allow(non_snake_case)]
pub mod pages {
    include!(concat!(env!("OUT_DIR"), "/pages.rs"));
}

#[cfg(test)]
#[path = "scan.rs"]
mod scan;
