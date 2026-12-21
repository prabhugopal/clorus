//! The standard library's namespaces, read from its files: `clorus.X` is
//! another name for `clojure.X` (see `parser::canonical_namespace`), for
//! every `clojure.X` the standard library has and no `clorus.X` of its own.

use std::path::{Path, PathBuf};

fn namespaces(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            namespaces(root, &path, out);
        } else if path.extension().is_some_and(|e| e == "clr") {
            let relative = path.strip_prefix(root).unwrap().with_extension("");
            let parts: Vec<_> = relative.iter().map(|p| p.to_string_lossy().replace('_', "-")).collect();
            out.push(parts.join("."));
        }
    }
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
