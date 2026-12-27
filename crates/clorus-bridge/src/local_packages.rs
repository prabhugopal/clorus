//! The local packages a bridge's build depends on: the project's path
//! dependencies, and every local package Cargo's resolution of them
//! reaches (a sibling crate one depends on by path, or through its
//! workspace). A build, and what `rustc` settled, holds while their
//! sources do: both keys hash them here, so the two cannot disagree.

use crate::*;

/// Where the packages found last are kept, with the stamp of what decided
/// them (see [`stamp`]).
const FILE: &str = "local-packages.json";

#[derive(serde::Serialize, serde::Deserialize)]
struct Found {
    stamp: String,
    packages: Vec<(String, PathBuf)>,
}

/// Hash the sources of every local package the bridge in `dir` reaches,
/// each by its name and content (see `source_fingerprint`), so a copy of
/// the project in another directory has the same key.
pub(crate) fn fingerprint(dependencies: &BTreeMap<String, RustDependency>, dir: &Path, hasher: &mut blake3::Hasher) {
    for (name, root) in packages(dependencies, dir) {
        hasher.update(name.as_bytes());
        source_fingerprint(&root, hasher);
    }
}

/// The local packages, by name: the path dependencies, then the other
/// local packages Cargo's resolution of the bridge reaches. Those are found
/// with `cargo metadata` when what decides them changed since they were
/// last found, else read as kept: a build that changed nothing runs no
/// Cargo. When Cargo cannot resolve the bridge (it is not written yet),
/// the path dependencies alone, and nothing kept.
pub(crate) fn packages(dependencies: &BTreeMap<String, RustDependency>, dir: &Path) -> Vec<(String, PathBuf)> {
    let mut packages: Vec<(String, PathBuf)> =
        dependencies.iter().filter_map(|(name, dependency)| Some((name.clone(), PathBuf::from(dependency.get_path()?)))).collect();
    let file = dir.join(FILE);
    let found = match read_json::<Found>(&file).filter(|kept| kept.stamp == stamp(dependencies, &kept.packages)) {
        Some(kept) => kept.packages,
        None => match resolved(dependencies, dir) {
            Some(found) => {
                write_json(&file, &Found { stamp: stamp(dependencies, &found), packages: found.clone() });
                found
            }
            None => Vec::new(),
        },
    };
    let direct: BTreeSet<PathBuf> = packages.iter().map(|(_, root)| canonical(root)).collect();
    let mut reached: Vec<(String, PathBuf)> = found.into_iter().filter(|(_, root)| !direct.contains(&canonical(root))).collect();
    reached.sort();
    packages.extend(reached);
    packages
}

/// The local packages Cargo's resolution of the bridge in `dir` has, but
/// the bridge's own crates: those with no source (a registry's or a git
/// repository's), by name and directory.
fn resolved(dependencies: &BTreeMap<String, RustDependency>, dir: &Path) -> Option<Vec<(String, PathBuf)>> {
    if !dir.join("Cargo.toml").is_file() {
        return None;
    }
    let output = cargo_with(dependencies, dir, &["metadata", "--format-version", "1"]).ok()?;
    if !output.status.success() {
        return None;
    }
    let metadata: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    let own = canonical(dir);
    let mut found = Vec::new();
    for package in metadata["packages"].as_array()? {
        if !package["source"].is_null() {
            continue;
        }
        let root = canonical(Path::new(package["manifest_path"].as_str()?).parent()?);
        if !root.starts_with(&own) {
            found.push((package["name"].as_str()?.to_string(), root));
        }
    }
    found.sort();
    Some(found)
}

/// What decides which local packages the bridge reaches: the project's
/// dependencies, and the manifest of each package found and of its
/// workspace (which a `workspace = true` dependency is declared in).
fn stamp(dependencies: &BTreeMap<String, RustDependency>, packages: &[(String, PathBuf)]) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(format!("{dependencies:?}\n").as_bytes());
    for (name, root) in packages {
        hasher.update(name.as_bytes());
        for manifest in [Some(root.join("Cargo.toml")), workspace_manifest(root)].into_iter().flatten() {
            hasher.update(manifest.to_string_lossy().as_bytes());
            let content = fs::read(&manifest).unwrap_or_default();
            hasher.update(&(content.len() as u64).to_le_bytes());
            hasher.update(&content);
        }
    }
    hasher.finalize().to_hex()[..16].to_string()
}

/// The manifest of the workspace the package at `root` is in, when it is
/// in one above it: the nearest `Cargo.toml` above with a `[workspace]`.
fn workspace_manifest(root: &Path) -> Option<PathBuf> {
    root.ancestors().skip(1).map(|dir| dir.join("Cargo.toml")).find(|manifest| {
        fs::read_to_string(manifest)
            .ok()
            .and_then(|text| text.parse::<toml::Table>().ok())
            .is_some_and(|table| table.contains_key("workspace"))
    })
}

/// `path` with links resolved, so one directory is one path (a temporary
/// directory is under a link on macOS); as it is when it cannot be.
fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}
