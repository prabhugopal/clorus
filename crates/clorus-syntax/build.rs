//! The standard library's namespaces, read from its files: `clorus.X` is
//! another name for `clojure.X` (see `parser::canonical_namespace`), for
//! every `clojure.X` the standard library has and no `clorus.X` of its own.

use std::path::{Path, PathBuf};

#[path = "src/source.rs"]
#[allow(dead_code)]
mod source;

fn namespaces(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            namespaces(root, &path, out);
        } else if source::is_source(&path) && declares_namespace(&path) {
            let relative = path.strip_prefix(root).unwrap().with_extension("");
            let parts: Vec<_> = relative.iter().map(|p| p.to_string_lossy().replace('_', "-")).collect();
            out.push(parts.join("."));
        }
    }
}

/// Whether the file's first form is an `ns` form: a namespace's file, not
/// one a namespace `load`s (whose first form is `in-ns`).
fn declares_namespace(path: &Path) -> bool {
    let Ok(source) = std::fs::read_to_string(path) else { return false };
    let code = source
        .lines()
        .map(str::trim_start)
        .find(|line| !line.is_empty() && !line.starts_with(';'))
        .unwrap_or_default();
    code.strip_prefix("(ns").is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
}

fn main() {
    let stdlib = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../stdlib");
    println!("cargo:rerun-if-changed={}", stdlib.display());
    let mut clojure = Vec::new();
    let mut clorus = Vec::new();
    namespaces(&stdlib.join("clojure"), &stdlib.join("clojure"), &mut clojure);
    namespaces(&stdlib.join("clorus"), &stdlib.join("clorus"), &mut clorus);
    clojure.retain(|ns| !clorus.contains(ns));
    clojure.sort();
    let list = clojure.iter().map(|ns| format!("{ns:?}")).collect::<Vec<_>>().join(", ");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("stdlib_namespaces.rs");
    std::fs::write(out, format!("&[{list}]")).unwrap();
}
