// Fixture: a scope that declares one name more than once. Every module is one
// combination, and `go` shows what a path that starts at the name leads to. It
// compiles under every `cfg` if the crates that are not scanned have what the
// case needs. Not compiled.
use rsactor::spawn;

pub mod real {
    pub mod error {
        #[derive(rsactor::Actor)]
        pub struct Worker;
    }
    #[derive(rsactor::Actor)]
    pub struct Event;
}

pub mod macros {
    macro_rules! error {
        () => {};
    }
    pub(crate) use error;
}

// ----- a module or type of this file, and an import -----

pub mod inline {
    mod error {
        #[derive(rsactor::Actor)]
        pub struct Worker;
    }
    use tracing::error;

    pub fn go() {
        crate::spawn::<error::Worker>(read());
    }
}

pub mod inline_cfg_import {
    mod error {
        #[derive(rsactor::Actor)]
        pub struct Worker;
    }
    #[cfg(feature = "tracing")]
    use tracing::error;

    pub fn go() {
        crate::spawn::<error::Worker>(read());
    }
}

pub mod cfg_inline_import {
    #[cfg(feature = "tracing")]
    mod error {
        #[derive(rsactor::Actor)]
        pub struct Worker;
    }
    use tracing::error;

    #[cfg(feature = "tracing")]
    pub fn go() {
        crate::spawn::<error::Worker>(read());
    }
}

// The crate has a module of the name.
pub mod cfg_inline_cfg_import {
    #[cfg(feature = "mock")]
    mod error {
        #[derive(rsactor::Actor)]
        pub struct Worker;
    }
    #[cfg(not(feature = "mock"))]
    use backend::error;

    pub fn go() {
        crate::spawn::<error::Worker>(read());
    }
}

// The path starts at `Worker`, whose own import starts at `error`.
pub mod reexport {
    pub mod error {
        #[derive(rsactor::Actor)]
        pub struct Worker;
    }
    pub use error::Worker;
    #[cfg(feature = "tracing")]
    use tracing::error;

    pub fn go() {
        crate::spawn::<Worker>(read());
    }
}

// The name is the whole path.
pub mod alone {
    #[derive(rsactor::Actor)]
    pub struct Event;
    use event_derive::Event;

    pub fn go() {
        crate::spawn::<Event>(read());
    }
}

pub mod alone_cfg_import {
    #[derive(rsactor::Actor)]
    pub struct Event;
    #[cfg(feature = "derive")]
    use event_derive::Event;

    pub fn go() {
        crate::spawn::<Event>(read());
    }
}

pub mod cfg_alone_cfg_import {
    #[cfg(feature = "mock")]
    #[derive(rsactor::Actor)]
    pub struct Event;
    #[cfg(not(feature = "mock"))]
    use backend::Event;

    pub fn go() {
        crate::spawn::<Event>(read());
    }
}

// ----- one of them, or both, imported from a scanned module -----

pub mod scanned_import {
    use crate::real::{error, Event};
    use event_derive::Event;
    use tracing::error;

    pub fn go() {
        crate::spawn::<error::Worker>(read());
        crate::spawn::<Event>(read());
    }
}

pub mod scanned_cfg_import {
    use crate::real::{error, Event};
    #[cfg(feature = "derive")]
    use event_derive::Event;
    #[cfg(feature = "tracing")]
    use tracing::error;

    pub fn go() {
        crate::spawn::<error::Worker>(read());
        crate::spawn::<Event>(read());
    }
}

pub mod inline_cfg_macro {
    mod error {
        #[derive(rsactor::Actor)]
        pub struct Worker;
    }
    #[cfg(debug_assertions)]
    use crate::macros::error;

    pub fn go() {
        crate::spawn::<error::Worker>(read());
    }
}

pub mod cfg_inline_cfg_scanned {
    #[cfg(feature = "mock")]
    mod error {
        #[derive(rsactor::Actor)]
        pub struct Worker;
    }
    #[cfg(not(feature = "mock"))]
    use crate::real::error;

    pub fn go() {
        crate::spawn::<error::Worker>(read());
    }
}

pub mod in_a_body {
    pub fn go() {
        use crate::real::error;
        #[cfg(feature = "tracing")]
        use tracing::error;
        crate::spawn::<error::Worker>(read());
    }
}

// ----- two imports from crates that are not scanned -----

// One is a module and the other a macro, but nothing says which.
pub mod imports {
    use sqlx::error;
    use tracing::error;

    pub fn go() {
        crate::spawn::<error::Worker>(read());
    }
}

pub mod cfg_imports {
    #[cfg(not(feature = "mock"))]
    use backend::error;
    #[cfg(feature = "mock")]
    use backend_mock::error;

    pub fn go() {
        crate::spawn::<error::Worker>(read());
    }
}

// ----- a macro with the name of what it is imported from -----

pub mod of_its_crate {
    use anyhow::anyhow;

    pub fn go() {
        crate::spawn::<anyhow::Worker>(read());
    }
}

pub mod cfg_of_its_crate {
    #[cfg(feature = "anyhow")]
    use anyhow::anyhow;

    #[cfg(feature = "anyhow")]
    pub fn go() {
        crate::spawn::<anyhow::Worker>(read());
    }
}

pub mod of_its_module {
    use color_eyre::eyre::{self, eyre};

    pub fn go() {
        crate::spawn::<eyre::Worker>(read());
    }
}

pub mod cfg_of_its_module {
    #[cfg(feature = "eyre")]
    use color_eyre::eyre::{self, eyre};

    #[cfg(feature = "eyre")]
    pub fn go() {
        crate::spawn::<eyre::Worker>(read());
    }
}

pub mod of_its_module_cfg_macro {
    use color_eyre::eyre;
    #[cfg(debug_assertions)]
    use color_eyre::eyre::eyre;

    pub fn go() {
        crate::spawn::<eyre::Worker>(read());
    }
}

// The package depends on `eyre` too.
pub mod macro_of_its_module_only {
    use color_eyre::eyre::eyre;

    pub fn go() {
        crate::spawn::<eyre::Worker>(read());
    }
}

pub mod of_a_scanned_module {
    mod error {
        macro_rules! error {
            () => {};
        }
        pub(crate) use error;
        #[derive(rsactor::Actor)]
        pub struct Worker;
    }
    use error::error;

    pub fn go() {
        crate::spawn::<error::Worker>(read());
    }
}

pub mod cfg_inline_cfg_of_its_module {
    #[cfg(feature = "mock")]
    mod eyre {
        #[derive(rsactor::Actor)]
        pub struct Worker;
    }
    #[cfg(not(feature = "mock"))]
    use color_eyre::eyre::{self, eyre};

    pub fn go() {
        crate::spawn::<eyre::Worker>(read());
    }
}

// ----- a module with a file of its own -----

pub mod cfg_file_cfg_import;
pub mod file_cfg_import;
