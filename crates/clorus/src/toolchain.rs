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
    for (path, _) in trim_plan(&cache_files(dir, wanted), above, to) {
        let _ = std::fs::remove_file(path);
    }
}

/// The files in `dir` that `wanted` picks: when each was last used (its
/// modification time, which a cache sets when it reads an entry), its
/// size, and its path.
fn cache_files(dir: &Path, wanted: impl Fn(&Path) -> bool) -> Vec<(std::time::SystemTime, u64, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    entries
        .flatten()
        .filter(|entry| wanted(&entry.path()))
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            meta.is_file()
                .then(|| (meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH), meta.len(), entry.path()))
        })
        .collect()
}

/// What `trim_cache` removes from `files`: nothing while they take at
/// most `above` bytes, else the least recently used until they take at
/// most `to`.
fn trim_plan(files: &[(std::time::SystemTime, u64, PathBuf)], above: u64, to: u64) -> Vec<(PathBuf, u64)> {
    let mut total: u64 = files.iter().map(|(_, len, _)| len).sum();
    if total <= above {
        return Vec::new();
    }
    let mut oldest_first: Vec<_> = files.iter().collect();
    oldest_first.sort();
    let mut removed = Vec::new();
    for (_, len, path) in oldest_first {
        if total <= to {
            break;
        }
        total -= len;
        removed.push((path.clone(), *len));
    }
    removed
}

/// One part of Clorus's cache, as `clorus cache` reports it: what it
/// holds, the limit it keeps itself to, and what its own trimming would
/// remove from it now.
pub struct CacheArea {
    /// Its name, the directory or file prefix it is kept under.
    pub name: &'static str,
    pub dir: PathBuf,
    pub bytes: u64,
    /// How many entries it holds, and what they are (`objects`).
    pub entries: usize,
    pub entry_kind: &'static str,
    /// Its limit, in words.
    pub policy: String,
    /// Its parts, each described on a line of its own (a Rust build
    /// directory's generations).
    pub parts: Vec<String>,
    /// What its trimming would remove now: each path and its size.
    pub stale: Vec<(PathBuf, u64)>,
    /// What removing those costs, when more than time: said with them.
    pub stale_note: Option<String>,
}

/// A part of the cache whose entries are the files in `dir` `wanted`
/// picks, trimmed as `trim_cache` trims them.
pub(crate) fn file_area(
    name: &'static str, dir: PathBuf, entry_kind: &'static str, wanted: impl Fn(&Path) -> bool, above: u64, to: u64,
) -> CacheArea {
    let files = cache_files(&dir, wanted);
    CacheArea {
        name,
        bytes: files.iter().map(|(_, len, _)| len).sum(),
        entries: files.len(),
        entry_kind,
        policy: format!("least recently used trimmed past {}, to {}", size(above), size(to)),
        parts: Vec::new(),
        stale: trim_plan(&files, above, to),
        stale_note: None,
        dir,
    }
}

/// The parts of Clorus's cache the compiler keeps (the standard library,
/// JIT objects, AOT objects), in `cache`.
pub fn cache_areas(cache: &Path) -> Vec<CacheArea> {
    vec![crate::stdlib_cache::area(cache), crate::object_cache::area(cache), crate::aot::area(cache)]
}

/// `age` as a person reads it: `3 min ago`, `5 h ago`, `2 days ago`.
pub fn age(age: std::time::Duration) -> String {
    let minutes = age.as_secs() / 60;
    match minutes {
        0 => "just now".to_string(),
        1..=59 => format!("{minutes} min ago"),
        60..=2879 => format!("{} h ago", minutes / 60),
        _ => format!("{} days ago", minutes / 1440),
    }
}

/// `bytes` as a person reads a size: `8.1 GiB`, `330 MiB`, `12 KiB`.
pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 || value >= 100.0 || value.fract() == 0.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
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
    fn a_cache_is_trimmed_only_past_its_limit_least_recently_used_first() {
        let t = |secs| std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(secs);
        let files = vec![(t(30), 40, PathBuf::from("new")), (t(10), 40, PathBuf::from("old")), (t(20), 40, PathBuf::from("mid"))];
        assert!(trim_plan(&files, 120, 60).is_empty());
        assert_eq!(trim_plan(&files, 100, 60), vec![(PathBuf::from("old"), 40), (PathBuf::from("mid"), 40)]);
        assert_eq!(trim_plan(&files, 100, 80), vec![(PathBuf::from("old"), 40)]);
    }

    #[test]
    fn sizes_and_ages_read_as_a_person_reads_them() {
        assert_eq!(size(512), "512 B");
        assert_eq!(size(64 << 20), "64 MiB");
        assert_eq!(size(330 << 20), "330 MiB");
        assert_eq!(size((81 << 30) / 10), "8.1 GiB");
        let minutes = |m: u64| std::time::Duration::from_secs(m * 60);
        assert_eq!(age(minutes(0)), "just now");
        assert_eq!(age(minutes(5)), "5 min ago");
        assert_eq!(age(minutes(185)), "3 h ago");
        assert_eq!(age(minutes(3 * 1440)), "3 days ago");
    }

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
