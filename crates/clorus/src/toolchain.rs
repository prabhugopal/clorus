//! Locating the native artifacts that compiled Clorus programs link against.
//!
//! The runtime archive must come from the same build as the running
//! compiler: generated code calls `clorus_*` symbols by name, so an archive
//! from an older build links against a different ABI (or fails to link at
//! all). Cargo writes `libclorus_runtime.a` into the same profile directory
//! as the `clorus` binary, and an installation places it in `<prefix>/lib`
//! beside `<prefix>/bin/clorus`. Both are derived from the executable's own
//! location, never from the current working directory.

use std::path::{Path, PathBuf};

/// Static archive name for the runtime on the host platform.
pub const RUNTIME_ARCHIVE: &str = if cfg!(windows) {
    "clorus_runtime.lib"
} else {
    "libclorus_runtime.a"
};

/// Environment variable that names the runtime archive explicitly.
pub const RUNTIME_LIB_ENV: &str = "CLORUS_RUNTIME_LIB";

/// Directories that may hold artifacts built or installed with `exe`.
///
/// Order matters: the executable's own directory first, then its cargo
/// profile directory when it runs from `deps/` (test harnesses), then the
/// installation `lib/` directory, then `$CLORUS_HOME/lib`.
pub fn artifact_dirs_for(exe: &Path, clorus_home: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(exe_dir) = exe.parent() {
        if exe_dir.file_name().and_then(|n| n.to_str()) == Some("deps") {
            // Cargo leaves unhashed copies of older outputs in deps/; the
            // current output is always in the profile directory above it.
            if let Some(profile_dir) = exe_dir.parent() {
                dirs.push(profile_dir.to_path_buf());
            }
        } else {
            dirs.push(exe_dir.to_path_buf());
        }
        if let Some(prefix) = exe_dir.parent() {
            dirs.push(prefix.join("lib"));
        }
    }
    if let Some(home) = clorus_home {
        dirs.push(home.join("lib"));
    }
    dirs.dedup();
    dirs
}

fn current_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(exe.canonicalize().unwrap_or(exe))
}

/// Directories searched for artifacts that belong to this compiler build.
pub fn artifact_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("CLORUS_HOME").map(PathBuf::from);
    match current_exe() {
        Some(exe) => artifact_dirs_for(&exe, home.as_deref()),
        None => home.map(|h| vec![h.join("lib")]).unwrap_or_default(),
    }
}

/// Path of the runtime static archive to link compiled programs against.
pub fn runtime_archive() -> Result<PathBuf, String> {
    if let Some(explicit) = std::env::var_os(RUNTIME_LIB_ENV) {
        let path = PathBuf::from(explicit);
        return if path.is_file() {
            Ok(path)
        } else {
            Err(format!("{RUNTIME_LIB_ENV}={} does not name a file", path.display()))
        };
    }
    let dirs = artifact_dirs();
    dirs.iter()
        .map(|dir| dir.join(RUNTIME_ARCHIVE))
        .find(|path| path.is_file())
        .ok_or_else(|| {
            let searched: Vec<String> = dirs.iter().map(|d| format!("  {}", d.display())).collect();
            format!(
                "runtime library {RUNTIME_ARCHIVE} not found. Searched:\n{}\n\
                 Build it with `cargo build -p clorus-runtime` (same profile as clorus), \
                 install with scripts/install/install.sh, or set {RUNTIME_LIB_ENV}.",
                searched.join("\n")
            )
        })
}

/// Environment variable that relocates a project's build output.
pub const TARGET_DIR_ENV: &str = "CLORUS_TARGET_DIR";

/// Directory for a project's build output: `$CLORUS_TARGET_DIR`, else
/// `target` relative to the project root (the current directory).
pub fn project_target_dir() -> PathBuf {
    std::env::var_os(TARGET_DIR_ENV)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("target"))
}

/// Environment variable that relocates the compiler's cache.
pub const CACHE_DIR_ENV: &str = "CLORUS_CACHE_DIR";

/// Where the compiler keeps what it can reuse between runs (the loaded
/// standard library): `$CLORUS_CACHE_DIR`, else the platform's cache
/// directory (`~/Library/Caches/clorus`, `$XDG_CACHE_HOME/clorus` or
/// `~/.cache/clorus`). None when there is no home to put it in.
pub fn cache_dir() -> Option<PathBuf> {
    let nonempty = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(dir) = nonempty(CACHE_DIR_ENV) {
        return Some(dir);
    }
    if cfg!(target_os = "macos") {
        return nonempty("HOME").map(|home| home.join("Library/Caches/clorus"));
    }
    if cfg!(windows) {
        return nonempty("LOCALAPPDATA").map(|local| local.join("clorus/cache"));
    }
    nonempty("XDG_CACHE_HOME")
        .map(|cache| cache.join("clorus"))
        .or_else(|| nonempty("HOME").map(|home| home.join(".cache/clorus")))
}

/// Remove the least recently modified files in `dir` that `wanted`
/// accepts, once together they take more than `above` bytes, until they
/// take `to` at most. A cache refreshes an entry's time when it uses it.
pub(crate) fn trim_cache(dir: &Path, wanted: impl Fn(&Path) -> bool, above: u64, to: u64) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = entries
        .flatten()
        .filter(|entry| wanted(&entry.path()))
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            meta.is_file()
                .then(|| (meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH), meta.len(), entry.path()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|(_, len, _)| len).sum();
    if total <= above {
        return;
    }
    files.sort();
    for (_, len, path) in files {
        if total <= to {
            break;
        }
        if std::fs::remove_file(path).is_ok() {
            total -= len;
        }
    }
}

/// Environment variable that names the stdlib root explicitly.
pub const STDLIB_ENV: &str = "CLORUS_STDLIB";

/// Stdlib sources loaded before user code, in dependency order.
pub const STARTUP_STDLIB: &[&str] = &["clojure/core.clrs", "clorus/compat/jvm.clrs", "rust.clrs"];

/// The source tree this compiler was built from (`<workspace>/stdlib`).
fn build_tree_stdlib() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../stdlib")
}

/// Stdlib roots for `exe`, most specific first: an explicit override, the
/// installation beside the executable, the source tree of this build, then
/// `$CLORUS_HOME` and `~/.clorus`. Never the current working directory: a
/// project must not silently shadow the compiler's own core library.
pub fn stdlib_dirs_for(
    exe: Option<&Path>,
    explicit: Option<&Path>,
    clorus_home: Option<&Path>,
    user_home: Option<&Path>,
) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(dir) = explicit {
        dirs.push(dir.to_path_buf());
    }
    if let Some(prefix) = exe.and_then(Path::parent).and_then(Path::parent) {
        dirs.push(prefix.join("stdlib"));
    }
    dirs.push(build_tree_stdlib());
    if let Some(home) = clorus_home {
        dirs.push(home.join("stdlib"));
    }
    if let Some(home) = user_home {
        dirs.push(home.join(".clorus/stdlib"));
    }
    dirs
}

/// The `clorus-interop` crate's source, which every bridge library is built
/// against (see `clorus-interop`): the installation's `interop/` beside
/// the executable, this build's source tree, then `$CLORUS_HOME`'s.
pub fn interop_crate_dirs_for(exe: Option<&Path>, clorus_home: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(prefix) = exe.and_then(Path::parent).and_then(Path::parent) {
        dirs.push(prefix.join("interop/clorus-interop"));
    }
    dirs.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../clorus-interop"));
    if let Some(home) = clorus_home {
        dirs.push(home.join("interop/clorus-interop"));
        dirs.push(home.join("crates/clorus-interop"));
    }
    dirs
}

/// The `clorus-interop` crate for this compiler.
pub fn interop_crate_dir() -> Result<PathBuf, String> {
    let home = std::env::var_os("CLORUS_HOME").map(PathBuf::from);
    let dirs = interop_crate_dirs_for(current_exe().as_deref(), home.as_deref());
    dirs.iter()
        .find(|dir| dir.join("Cargo.toml").is_file())
        .map(|dir| dir.canonicalize().unwrap_or_else(|_| dir.clone()))
        .ok_or_else(|| {
            let searched: Vec<String> = dirs.iter().map(|d| format!("  {}", d.display())).collect();
            format!("the clorus-interop crate, which Rust dependencies build against, is not installed. Searched:\n{}", searched.join("\n"))
        })
}

/// Stdlib roots for this process.
pub fn stdlib_dirs() -> Vec<PathBuf> {
    let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
    stdlib_dirs_for(
        current_exe().as_deref(),
        var(STDLIB_ENV).as_deref(),
        var("CLORUS_HOME").as_deref(),
        var("HOME").as_deref(),
    )
}

/// Locate a stdlib source such as `clojure/set.clrs`.
pub fn stdlib_file(relative: &str) -> Result<PathBuf, String> {
    let dirs = stdlib_dirs();
    dirs.iter()
        .map(|dir| dir.join(relative))
        .find(|path| path.is_file())
        .ok_or_else(|| {
            let searched: Vec<String> = dirs.iter().map(|d| format!("  {}", d.display())).collect();
            format!("stdlib file {relative} not found. Searched:\n{}", searched.join("\n"))
        })
}

/// `clorus.string.utils` -> `clorus/string/utils.clrs`.
pub fn stdlib_relative_path(namespace: &str) -> String {
    // As Clojure munges a namespace into its file: a-b.c-d is a_b/c_d.
    format!("{}.{}", namespace.replace('.', "/").replace('-', "_"), clorus_syntax::source::EXTENSION)
}

/// The namespace a stdlib file (`clojure/core.clrs`) defines.
pub fn namespace_of_stdlib_file(relative: &str) -> String {
    let stem = std::path::Path::new(relative).with_extension("");
    stem.to_string_lossy().replace('/', ".").replace('_', "-")
}

/// Every namespace a program can require: the stdlib's and those of the
/// project's source directories, sorted.
pub fn available_namespaces(project_root: &Path, source_dirs: &[String]) -> Vec<String> {
    fn walk(dir: &Path, base: &Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, base, out);
            } else if let (true, Ok(relative)) = (clorus_syntax::source::is_source(&path), path.strip_prefix(base)) {
                let name = relative.with_extension("").to_string_lossy().replace(std::path::MAIN_SEPARATOR, ".");
                out.push(name.replace('_', "-"));
            }
        }
    }
    let mut out = Vec::new();
    for dir in stdlib_dirs() {
        walk(&dir, &dir, &mut out);
    }
    for dir in source_dirs {
        let root = project_root.join(dir);
        walk(&root, &root, &mut out);
    }
    out.sort();
    out.dedup();
    out
}

/// The project source directories when the manifest names none.
pub const DEFAULT_SOURCE_DIRS: &[&str] = &["src"];

/// The source file of `namespace`, the one rule every engine loads by:
/// `clojure.*` and `clorus.*` from the stdlib; any other `a.b-c` as Clojure names its file,
/// `a/b_c.clrs` or `a/b_c.clrs`, else as `a/b-c.clrs` or `a/b-c.clrs`, under
/// each of `source_dirs` (relative to `project_root`) in order.
pub fn resolve_namespace(namespace: &str, project_root: &Path, source_dirs: &[String]) -> Result<PathBuf, String> {
    if namespace.is_empty() {
        return Err("Invalid namespace: empty name".to_string());
    }
    if matches!(namespace.split('.').next(), Some("clorus" | "clojure")) {
        return stdlib_file(&stdlib_relative_path(namespace))
            .map_err(|e| format!("Stdlib module not found: {namespace} ({e})"));
    }
    let module_path = namespace.replace('.', "/");
    let munged = module_path.replace('-', "_");
    let mut paths = vec![munged];
    if !paths.contains(&module_path) {
        paths.push(module_path);
    }
    let mut searched = Vec::new();
    for dir in source_dirs {
        for path in &paths {
            for ext in clorus_syntax::source::EXTENSIONS {
                let candidate = project_root.join(dir).join(format!("{path}.{ext}"));
                if candidate.is_file() {
                    return Ok(candidate);
                }
                searched.push(candidate.display().to_string());
            }
        }
    }
    Err(format!("Module '{namespace}' not found. Searched: {}", searched.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stdlib_prefers_override_then_install_then_build_tree() {
        let dirs = stdlib_dirs_for(
            Some(Path::new("/opt/clorus/bin/clorus")),
            Some(Path::new("/override")),
            Some(Path::new("/h")),
            Some(Path::new("/u")),
        );
        assert_eq!(dirs[0], PathBuf::from("/override"));
        assert_eq!(dirs[1], PathBuf::from("/opt/clorus/stdlib"));
        assert_eq!(dirs[2], build_tree_stdlib());
        assert_eq!(&dirs[3..], &[PathBuf::from("/h/stdlib"), PathBuf::from("/u/.clorus/stdlib")]);
        assert!(build_tree_stdlib().join("clojure/core.clrs").is_file());
    }

    #[test]
    fn namespace_maps_to_nested_stdlib_file() {
        assert_eq!(stdlib_relative_path("clorus.string.utils"), "clorus/string/utils.clrs");
        assert_eq!(stdlib_relative_path("clojure.pprint.column-writer"), "clojure/pprint/column_writer.clrs");
        assert_eq!(namespace_of_stdlib_file("clojure/pprint/column_writer.clrs"), "clojure.pprint.column-writer");
    }

    #[test]
    fn profile_binary_uses_its_own_directory_then_install_lib() {
        let dirs = artifact_dirs_for(Path::new("/w/target/release/clorus"), None);
        assert_eq!(dirs, vec![PathBuf::from("/w/target/release"), PathBuf::from("/w/target/lib")]);
    }

    #[test]
    fn deps_binary_skips_stale_deps_copies() {
        let dirs = artifact_dirs_for(Path::new("/w/target/release/deps/cli-1234"), None);
        assert_eq!(dirs[0], PathBuf::from("/w/target/release"));
        assert!(!dirs.contains(&PathBuf::from("/w/target/release/deps")));
    }

    #[test]
    fn installed_binary_finds_prefix_lib_then_home() {
        let dirs = artifact_dirs_for(Path::new("/opt/clorus/bin/clorus"), Some(Path::new("/h")));
        assert_eq!(
            dirs,
            vec![PathBuf::from("/opt/clorus/bin"), PathBuf::from("/opt/clorus/lib"), PathBuf::from("/h/lib")]
        );
    }
}

/// The macOS version a program is built for, one for all its parts: the
/// Rust bridge's crates (`MACOSX_DEPLOYMENT_TARGET` for Cargo, which the
/// `cc` crate's C and assembly also follow) and the executable's link
/// (`-mmacosx-version-min`). Otherwise `cc` builds for the SDK's version
/// and the linker warns an object is "built for newer macOS version than
/// being linked". The user's `MACOSX_DEPLOYMENT_TARGET`, else the running
/// system's version (`15.8`). None off macOS.
pub fn macos_deployment_target() -> Option<String> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    static TARGET: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    TARGET
        .get_or_init(|| {
            let chosen = std::env::var("MACOSX_DEPLOYMENT_TARGET").ok().filter(|v| !v.trim().is_empty());
            chosen.or_else(|| {
                let output = std::process::Command::new("sw_vers").arg("-productVersion").output().ok()?;
                major_minor(String::from_utf8_lossy(&output.stdout).trim())
            })
        })
        .clone()
}

/// `15.8` of a version `15.8.3`; None of one that is no version.
fn major_minor(version: &str) -> Option<String> {
    let mut parts = version.split('.');
    let major = parts.next().filter(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))?;
    let minor = parts.next().filter(|p| p.chars().all(|c| c.is_ascii_digit())).unwrap_or("0");
    Some(format!("{major}.{}", if minor.is_empty() { "0" } else { minor }))
}

#[cfg(test)]
mod deployment_tests {
    use super::major_minor;

    #[test]
    fn a_version_is_its_major_and_minor() {
        assert_eq!(major_minor("15.8.3").as_deref(), Some("15.8"));
        assert_eq!(major_minor("26.0").as_deref(), Some("26.0"));
        assert_eq!(major_minor("26").as_deref(), Some("26.0"));
        assert_eq!(major_minor(""), None);
        assert_eq!(major_minor("Darwin"), None);
    }
}
