// Copyright 2022 Jeff Kim <hiking90@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Turns `cargo metadata` output into a [`ScanInput`].
//!
//! `cargo metadata --format-version 1 --no-deps` is run directly and only the
//! fields used here are deserialised. The `cargo_metadata` crate would pull
//! about 60 crates into the workspace lockfile (`toml`, `url`, `icu_*` via
//! `cargo-util-schemas`), and every one of them is in `cargo audit`'s scope.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;

use crate::{CrateSpec, ScanInput};

/// The rsactor crate itself is never in the declaration scope: its
/// items are built-in knowledge, and its own sources declare no actors
/// outside doc comments and `#[cfg(test)]`.
const RSACTOR_PACKAGE: &str = "rsactor";

/// What the user asked to scan.
#[derive(Debug, Clone, Default)]
pub struct Selection {
    pub manifest_path: Option<PathBuf>,
    pub package: Option<String>,
    pub example: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Metadata {
    /// The workspace members: `--no-deps` lists nothing else.
    packages: Vec<Package>,
    workspace_root: PathBuf,
}

#[derive(Debug, Deserialize)]
struct Package {
    name: String,
    id: String,
    manifest_path: PathBuf,
    targets: Vec<Target>,
    dependencies: Vec<Dependency>,
}

#[derive(Debug, Deserialize)]
struct Target {
    name: String,
    kind: Vec<String>,
    src_path: PathBuf,
}

impl Target {
    fn is(&self, kind: &str) -> bool {
        self.kind.iter().any(|k| k == kind)
    }

    /// For a lib target cargo reports its crate types as the kind: `lib` by
    /// default, or whatever `crate-type` in the manifest names.
    fn is_lib(&self) -> bool {
        ["lib", "rlib", "dylib", "cdylib", "staticlib"]
            .iter()
            .any(|kind| self.is(kind))
    }
}

#[derive(Debug, Deserialize)]
struct Dependency {
    /// Package name, not the name the source uses when `rename` is set.
    name: String,
    rename: Option<String>,
    /// `None` for `[dependencies]`, else `dev` or `build`.
    kind: Option<String>,
    /// Set for path dependencies.
    path: Option<PathBuf>,
}

pub struct Workspace {
    metadata: Metadata,
    /// Package whose manifest was passed with `--manifest-path`, or without
    /// that option the member the current directory belongs to, if any.
    manifest_package: Option<usize>,
}

impl Workspace {
    pub fn load(selection: &Selection) -> Result<Workspace, String> {
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let mut command = Command::new(cargo);
        command.args(["metadata", "--format-version", "1", "--no-deps"]);
        if let Some(path) = &selection.manifest_path {
            command.arg("--manifest-path").arg(path);
        }
        let output = command
            .output()
            .map_err(|error| format!("cannot run cargo metadata: {error}"))?;
        if !output.status.success() {
            return Err(format!(
                "cargo metadata failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        let metadata: Metadata = serde_json::from_slice(&output.stdout)
            .map_err(|error| format!("cannot read cargo metadata output: {error}"))?;

        let manifest_package = match &selection.manifest_path {
            Some(path) => path.canonicalize().ok().and_then(|path| {
                metadata
                    .packages
                    .iter()
                    .position(|p| p.manifest_path.canonicalize().ok().as_deref() == Some(&*path))
            }),
            None => std::env::current_dir()
                .and_then(|dir| dir.canonicalize())
                .ok()
                .and_then(|dir| package_of_dir(&metadata, &dir)),
        };
        Ok(Workspace {
            metadata,
            manifest_package,
        })
    }

    /// `--package`, else the package of `--manifest-path` or, without that
    /// option, of the current directory.
    fn package(&self, selection: &Selection) -> Result<&Package, String> {
        let packages = &self.metadata.packages;
        if let Some(name) = &selection.package {
            return packages
                .iter()
                .find(|p| &p.name == name)
                .ok_or_else(|| format!("package `{name}` is not a workspace member"));
        }
        self.manifest_package
            .map(|index| &packages[index])
            .ok_or_else(|| "virtual workspace: pass --package NAME".to_string())
    }

    /// Builds the scan input for the selection: one example, or the
    /// package's lib and bins merged into one graph.
    pub fn input(&self, selection: &Selection) -> Result<ScanInput, String> {
        let package = self.package(selection)?;
        let is_rsactor = package.name == RSACTOR_PACKAGE;
        let spec = |target: &Target, kind: &str| self.spec(package, target, kind);

        let targets: Vec<CrateSpec> = match &selection.example {
            Some(example) => {
                let target = package
                    .targets
                    .iter()
                    .find(|t| t.is("example") && &t.name == example)
                    .ok_or_else(|| {
                        format!("package `{}` has no example `{example}`", package.name)
                    })?;
                vec![spec(target, "example")]
            }
            None => package
                .targets
                .iter()
                .filter(|t| (t.is_lib() && !is_rsactor) || t.is("bin"))
                .map(|t| spec(t, if t.is_lib() { "lib" } else { "bin" }))
                .collect(),
        };

        // The package lib (for an example) and the libs of workspace members
        // the package depends on, directly or through other members (a facade
        // may re-export an actor of a crate the package does not name).
        // rsactor is excluded even when it is "the package lib", which is the
        // case for the rsactor examples.
        let mut declarations: Vec<CrateSpec> = Vec::new();
        if selection.example.is_some() && !is_rsactor {
            declarations.extend(
                package
                    .targets
                    .iter()
                    .filter(|t| t.is_lib())
                    .map(|t| spec(t, "lib")),
            );
        }
        let mut visited = vec![&package.id];
        let mut pending = vec![package];
        while let Some(dependent) = pending.pop() {
            for dependency in &dependent.dependencies {
                // Dev-dependencies are linked into examples, not into the lib
                // and bins, and only those of the selected package.
                let linked = match dependency.kind.as_deref() {
                    None => true,
                    Some("dev") => selection.example.is_some() && dependent.id == package.id,
                    Some(_) => false,
                };
                if !linked || dependency.path.is_none() || dependency.name == RSACTOR_PACKAGE {
                    continue;
                }
                let mut members = self.metadata.packages.iter();
                let Some(member) = members.find(|m| m.name == dependency.name) else {
                    continue;
                };
                if visited.contains(&&member.id) {
                    continue;
                }
                visited.push(&member.id);
                pending.push(member);
                for target in member.targets.iter().filter(|t| t.is_lib()) {
                    let lib = self.spec(member, target, "lib");
                    let known = targets
                        .iter()
                        .chain(declarations.iter())
                        .any(|s| s.target == lib.target);
                    if !known {
                        declarations.push(lib);
                    }
                }
            }
        }

        Ok(ScanInput {
            name: selection
                .example
                .clone()
                .unwrap_or_else(|| package.name.clone()),
            targets,
            declarations,
            base_dir: self.metadata.workspace_root.clone(),
        })
    }

    /// Example names of the selected package, for the "no actors" guidance.
    pub fn examples(&self, selection: &Selection) -> Result<Vec<String>, String> {
        let package = self.package(selection)?;
        let mut names: Vec<String> = package
            .targets
            .iter()
            .filter(|t| t.is("example"))
            .map(|t| t.name.clone())
            .collect();
        names.sort();
        Ok(names)
    }

    fn spec(&self, package: &Package, target: &Target, kind: &str) -> CrateSpec {
        let name = crate_name(&target.name);
        CrateSpec {
            target: format!("{kind}:{name}"),
            name,
            root: target.src_path.clone(),
            renames: self.renames(package),
        }
    }

    /// `engine = { package = "router", .. }`: the name the package's sources
    /// use, and the crate it stands for.
    fn renames(&self, package: &Package) -> HashMap<String, String> {
        package
            .dependencies
            .iter()
            .filter_map(|dependency| {
                let written = dependency.rename.as_deref()?;
                // A member may set another name for its lib in `[lib]`.
                let lib = self
                    .metadata
                    .packages
                    .iter()
                    .filter(|m| dependency.path.is_some() && m.name == dependency.name)
                    .flat_map(|m| &m.targets)
                    .find(|t| t.is_lib())
                    .map_or(dependency.name.as_str(), |t| t.name.as_str());
                Some((crate_name(written), crate_name(lib)))
            })
            .collect()
    }
}

/// The member whose directory contains `dir`; the innermost one, because the
/// workspace root may itself be a package.
fn package_of_dir(metadata: &Metadata, dir: &Path) -> Option<usize> {
    let depth = |package: &Package| {
        let root = package.manifest_path.canonicalize().ok()?;
        let root = root.parent()?;
        dir.starts_with(root).then(|| root.components().count())
    };
    let packages = metadata.packages.iter().enumerate();
    packages
        .filter_map(|(i, p)| Some((depth(p)?, i)))
        .max()
        .map(|(_, i)| i)
}

/// A package or target name as written in paths.
fn crate_name(name: &str) -> String {
    name.replace('-', "_")
}
