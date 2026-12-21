//! A project's Clorus dependencies, as Clojure's and Rust's are: source,
//! compiled by the program that uses them. A dependency is a directory
//! with a `Clorus.toml` (`{ path = "../lib" }`) or a `.clip` package,
//! which is such a directory archived (see `pack`). Its source directories
//! join the program's source path, so `require` finds its namespaces; its
//! Rust dependencies join the program's; its own dependencies are
//! resolved in turn. `clojure.core` is the program's: a library compiles
//! against it and carries no copy.

use crate::manifest::{ClorusDependency, InterfaceSpec, Manifest, RustDependency};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Resolve `manifest`'s Clorus dependencies, transitively, for the project
/// in the current directory: their source directories (absolute), in
/// dependency order. Their Rust dependencies are added to `manifest`'s,
/// with their paths made absolute; one the project names itself stays the
/// project's.
pub fn resolve(manifest: &mut Manifest) -> Result<Vec<String>, String> {
    let root = std::env::current_dir().map_err(|e| format!("cannot read the current directory: {e}"))?;
    let mut resolution = Resolution { source_dirs: Vec::new(), seen: HashSet::new(), rust: Vec::new() };
    let dependencies = manifest.resolve_dependencies()?;
    let mut names: Vec<_> = dependencies.keys().cloned().collect();
    names.sort();
    for name in names {
        resolution.dependency(&name, &dependencies[&name], &root)?;
    }
    for (name, dependency) in resolution.rust {
        manifest.rust_dependencies.entry(name).or_insert(dependency);
    }
    Ok(resolution.source_dirs)
}

struct Resolution {
    source_dirs: Vec<String>,
    seen: HashSet<PathBuf>,
    rust: Vec<(String, RustDependency)>,
}

impl Resolution {
    /// Add the dependency `name`, declared by the project in `base`.
    fn dependency(&mut self, name: &str, dependency: &ClorusDependency, base: &Path) -> Result<(), String> {
        let path = match dependency {
            ClorusDependency::Path { path } => base.join(path),
            ClorusDependency::Git { git, .. } => {
                return Err(format!("dependency {name}: git dependencies ({git}) are not supported yet"))
            }
            ClorusDependency::Simple(version) => {
                return Err(format!(
                    "dependency {name} = \"{version}\": there is no package registry yet; give it a path"
                ))
            }
            ClorusDependency::Workspace { .. } => {
                return Err(format!("dependency {name}: the workspace does not define it"))
            }
        };
        let directory = if path.extension().is_some_and(|ext| ext == "clip") {
            crate::pack::unpack(&path)?
        } else {
            path
        };
        let directory = directory
            .canonicalize()
            .map_err(|e| format!("dependency {name}: cannot find {}: {e}", directory.display()))?;
        if !self.seen.insert(directory.clone()) {
            return Ok(());
        }
        let manifest_path = directory.join("Clorus.toml");
        let manifest = Manifest::from_file(&manifest_path)
            .map_err(|e| format!("dependency {name} ({}): {e}", directory.display()))?;
        warn_if_no_stdlib(&manifest, &manifest_path);
        // Its own dependencies first: its namespaces may require theirs.
        let mut names: Vec<_> = manifest.dependencies.keys().cloned().collect();
        names.sort();
        for dependency_name in names {
            self.dependency(&dependency_name, &manifest.dependencies[&dependency_name], &directory)?;
        }
        for dir in manifest.source_dirs() {
            self.source_dirs.push(directory.join(dir).to_string_lossy().into_owned());
        }
        let mut rust: Vec<_> = manifest.rust_dependencies.into_iter().collect();
        rust.sort_by(|a, b| a.0.cmp(&b.0));
        for (rust_name, dependency) in rust {
            self.rust.push((rust_name, rebased(dependency, &directory)));
        }
        Ok(())
    }
}

/// `dependency` with its paths taken from `base`.
fn rebased(dependency: RustDependency, base: &Path) -> RustDependency {
    let absolute = |path: String| base.join(path).to_string_lossy().into_owned();
    match dependency {
        RustDependency::Path { path } => RustDependency::Path { path: absolute(path) },
        RustDependency::WithInterface { path, interface } => RustDependency::WithInterface {
            path: absolute(path),
            interface: match interface {
                InterfaceSpec::Path(interface) => InterfaceSpec::Path(absolute(interface)),
                other => other,
            },
        },
        RustDependency::WithVersionInterface { version, interface } => RustDependency::WithVersionInterface {
            version,
            interface: match interface {
                InterfaceSpec::Path(interface) => InterfaceSpec::Path(absolute(interface)),
                other => other,
            },
        },
        other => other,
    }
}

/// `stdlib = false` once compiled a project without `clojure.core`. Clojure
/// has no such mode, and Clorus's core library is written in Clorus, so
/// it is always loaded; say so where a manifest still asks.
pub fn warn_if_no_stdlib(manifest: &Manifest, path: &Path) {
    if manifest.build.stdlib == Some(false) {
        eprintln!(
            "warning: {}: `stdlib = false` has no effect: clojure.core is always loaded, as in Clojure",
            path.display()
        );
    }
}

/// The directory a `.clip` package unpacks to under `target`.
pub fn unpack_dir(clip: &Path) -> PathBuf {
    let stem = clip.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    clorus::toolchain::project_target_dir().join("deps").join(stem)
}

/// Whether `dir` holds an unpacked copy no older than `clip`.
pub fn is_current(dir: &Path, clip: &Path) -> bool {
    let modified = |p: &Path| fs::metadata(p).and_then(|m| m.modified()).ok();
    match (modified(&dir.join("Clorus.toml")), modified(clip)) {
        (Some(unpacked), Some(packed)) => unpacked >= packed,
        _ => false,
    }
}
