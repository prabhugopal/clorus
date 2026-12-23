//! A project's Rust bridge: the one library holding every adapter the
//! program calls Rust through (see `clorus-interop`), built by Cargo
//! against the project's `[rust-dependencies]`.
//!
//! It is a generated crate under the target directory, `clorus-bridge`:
//! its `Cargo.toml` names the project's Rust dependencies as Cargo specs,
//! and `clorus-interop`; its `lib.rs` is the adapters. Cargo resolves,
//! fetches and compiles everything, and keeps the crate's `Cargo.lock`, so
//! the versions stay what they were resolved to until `cargo update`.
//!
//! A build is cached: its key is a hash of everything the library depends
//! on (the generated sources, the lock file, the sources of path
//! dependencies, the Rust compiler's version and the bridge ABI). When the
//! key matches the last build's, the library is used as it is and Cargo is
//! not run at all: an edit to a program that makes no new kind of Rust call
//! never waits for `rustc`.
//!
//! Each build's library is kept under a name with its key, so a REPL that
//! has one loaded can load the next beside it: a library is never
//! unloaded while values it made may still be alive.

use crate::manifest::RustDependency;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The name of the generated crate, and of its library.
const CRATE: &str = "clorus_bridge";

/// What a bridge is built from.
#[derive(Debug, Default, Clone)]
pub struct BridgeSpec {
    /// The project's Rust dependencies, by the name code imports them by,
    /// with paths absolute.
    pub dependencies: BTreeMap<String, RustDependency>,
    /// Adapters, by their exported symbol: each one Rust item (a function
    /// with `#[no_mangle]`, and any statics it uses).
    pub adapters: BTreeMap<String, String>,
}

/// A built bridge library.
#[derive(Debug, Clone, PartialEq)]
pub struct Bridge {
    /// For the JIT to load.
    pub dynamic_lib: PathBuf,
    /// For an executable built ahead of time to link.
    pub static_lib: PathBuf,
    /// Whether this call ran Cargo (false: the last build was current).
    pub built: bool,
}

/// The directory the bridge crate lives in.
pub fn bridge_dir(target: &Path) -> PathBuf {
    target.join("clorus-bridge")
}

/// Build `spec`'s bridge in `target` (the project's target directory), or
/// reuse the last build when nothing it depends on changed.
pub fn build(spec: &BridgeSpec, target: &Path, verbose: bool) -> Result<Bridge, String> {
    let dir = bridge_dir(target);
    fs::create_dir_all(dir.join("src")).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let cargo_toml = cargo_toml(spec)?;
    let lib_rs = lib_rs(spec);
    write_if_changed(&dir.join("Cargo.toml"), &cargo_toml)?;
    write_if_changed(&dir.join("src/lib.rs"), &lib_rs)?;

    let key = cache_key(spec, &dir, &cargo_toml, &lib_rs)?;
    let kept = kept_libraries(&dir, &key);
    if kept.0.is_file() && kept.1.is_file() {
        if verbose {
            eprintln!("   Rust bridge {key}: current, Cargo not run");
        }
        return Ok(Bridge { dynamic_lib: kept.0, static_lib: kept.1, built: false });
    }

    crate::status::status("Compiling", format!("Rust bridge ({} adapters)", spec.adapters.len()));
    let mut cargo = Command::new("cargo");
    cargo.arg("build").arg("--release").arg("--lib").current_dir(&dir);
    if spec.dependencies.values().all(|d| d.get_path().is_some()) {
        // Nothing to fetch: never touch the network.
        cargo.arg("--offline");
    }
    let output = cargo.output().map_err(|e| format!("cannot run cargo: {e}"))?;
    if !output.status.success() {
        return Err(format!("the Rust bridge does not compile:\n{}", String::from_utf8_lossy(&output.stderr).trim_end()));
    }
    let built_dir = dir.join("target/release");
    let (dynamic, static_) = (built_dir.join(dynamic_name(CRATE)), built_dir.join(format!("lib{CRATE}.a")));
    for path in [&dynamic, &static_] {
        if !path.is_file() {
            return Err(format!("cargo built the Rust bridge but left no {}", path.display()));
        }
    }
    // The key again: a first build writes Cargo.lock, which is part of it.
    let key = cache_key(spec, &dir, &cargo_toml, &lib_rs)?;
    let kept = kept_libraries(&dir, &key);
    fs::create_dir_all(kept.0.parent().expect("kept libraries have a directory")).map_err(|e| e.to_string())?;
    copy_atomically(&dynamic, &kept.0)?;
    copy_atomically(&static_, &kept.1)?;
    Ok(Bridge { dynamic_lib: kept.0, static_lib: kept.1, built: true })
}

/// `Cargo.toml` of the bridge crate.
fn cargo_toml(spec: &BridgeSpec) -> Result<String, String> {
    let interop = clorus::toolchain::interop_crate_dir()?;
    let mut dependencies = toml::Table::new();
    for (name, dependency) in &spec.dependencies {
        dependencies.insert(name.clone(), dependency.cargo_spec());
    }
    let mut interop_spec = toml::Table::new();
    interop_spec.insert("path".into(), toml::Value::String(interop.to_string_lossy().into_owned()));
    dependencies.insert("clorus-interop".into(), toml::Value::Table(interop_spec));
    // A table of its own, so each dependency's keys stay under it
    // (`[dependencies.uuid]`), however Cargo spells the spec.
    let mut manifest = toml::Table::new();
    manifest.insert("dependencies".into(), toml::Value::Table(dependencies));
    let dependencies = toml::to_string(&manifest).map_err(|e| format!("cannot write the bridge's dependencies: {e}"))?;
    Ok(format!(
        "# Generated by clorus from Clorus.toml: edit that instead.\n\
         [package]\nname = \"{CRATE}\"\nversion = \"0.0.0\"\nedition = \"2021\"\npublish = false\n\n\
         # Not part of any Cargo workspace the project sits in.\n[workspace]\n\n\
         [lib]\ncrate-type = [\"cdylib\", \"staticlib\"]\n\n\
         [profile.release]\n# A panic is an exception Clorus catches, never an abort.\npanic = \"unwind\"\n\n\
         {dependencies}"
    ))
}

/// `src/lib.rs` of the bridge crate: its initializer and the adapters, in
/// symbol order so the same adapters always make the same source.
fn lib_rs(spec: &BridgeSpec) -> String {
    let mut out = String::from(
        "// Generated by clorus: the adapters this program calls Rust through.\n\
         #![allow(unused, non_snake_case, clippy::all)]\n\n\
         /// Called by the runtime when it loads this library, with the table\n\
         /// every adapter converts values through; false refuses a runtime of\n\
         /// another bridge ABI.\n\
         #[no_mangle]\n\
         pub unsafe extern \"C\" fn clorus_bridge_init(api: *const clorus_interop::Api) -> bool {\n    \
         clorus_interop::install(api)\n}\n",
    );
    for adapter in spec.adapters.values() {
        out.push('\n');
        out.push_str(adapter.trim_end());
        out.push('\n');
    }
    out
}

fn write_if_changed(path: &Path, text: &str) -> Result<(), String> {
    if fs::read_to_string(path).ok().as_deref() == Some(text) {
        return Ok(());
    }
    fs::write(path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// The cache key of a build: what its library depends on.
fn cache_key(spec: &BridgeSpec, dir: &Path, cargo_toml: &str, lib_rs: &str) -> Result<String, String> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(format!("bridge-abi {}\n", clorus_interop::ABI_VERSION).as_bytes());
    hasher.update(rust_compiler_version(dir)?.as_bytes());
    hasher.update(cargo_toml.as_bytes());
    hasher.update(lib_rs.as_bytes());
    if let Ok(lock) = fs::read(dir.join("Cargo.lock")) {
        hasher.update(&lock);
    }
    for (name, dependency) in &spec.dependencies {
        if let Some(path) = dependency.get_path() {
            hasher.update(name.as_bytes());
            source_fingerprint(Path::new(path), &mut hasher);
        }
    }
    Ok(hasher.finalize().to_hex()[..16].to_string())
}

/// The Rust compiler's version, as `rustc -vV` reports it: a bridge built
/// by another compiler is rebuilt. It runs in `dir`, where the build runs,
/// so rustup picks the toolchain the build uses (and the process's own
/// directory may be gone).
fn rust_compiler_version(dir: &Path) -> Result<String, String> {
    let output = Command::new("rustc").arg("-vV").current_dir(dir).output().map_err(|e| format!("cannot run rustc: {e}"))?;
    if !output.status.success() {
        return Err(format!("rustc -vV failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// What a path dependency's build depends on: every file under it but its
/// own build output, by name, size and modification time.
fn source_fingerprint(root: &Path, hasher: &mut blake3::Hasher) {
    let mut files = Vec::new();
    collect_files(root, root, &mut files);
    files.sort();
    for (relative, size, modified) in files {
        hasher.update(relative.as_bytes());
        hasher.update(&size.to_le_bytes());
        hasher.update(&modified.to_le_bytes());
    }
}

fn collect_files(root: &Path, dir: &Path, files: &mut Vec<(String, u64, u128)>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        if name == "target" || name == ".git" {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_dir() {
            collect_files(root, &path, files);
        } else {
            let modified = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            let relative = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().into_owned();
            files.push((relative, meta.len(), modified));
        }
    }
}

/// Where the build with `key` keeps its libraries.
fn kept_libraries(dir: &Path, key: &str) -> (PathBuf, PathBuf) {
    let lib = dir.join("lib");
    (lib.join(dynamic_name(&format!("{CRATE}_{key}"))), lib.join(format!("lib{CRATE}_{key}.a")))
}

fn dynamic_name(stem: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("lib{stem}.dylib")
    } else if cfg!(windows) {
        format!("{stem}.dll")
    } else {
        format!("lib{stem}.so")
    }
}

/// Copy `from` to `to` so that a reader never sees half a file.
fn copy_atomically(from: &Path, to: &Path) -> Result<(), String> {
    let partial = to.with_extension("partial");
    fs::copy(from, &partial).map_err(|e| format!("cannot copy {}: {e}", from.display()))?;
    fs::rename(&partial, to).map_err(|e| format!("cannot write {}: {e}", to.display()))
}

/// A loaded bridge library: kept loaded for the life of the process.
pub struct LoadedBridge {
    _library: libloading::Library,
}

/// Load `bridge`'s library into this process, its symbols visible to the
/// JIT, and hand it the runtime's table.
pub fn load(bridge: &Bridge) -> Result<LoadedBridge, String> {
    let library = crate::session::load_dynamic_library(&bridge.dynamic_lib)?;
    let accepted = unsafe {
        let init: libloading::Symbol<unsafe extern "C" fn(*const clorus_interop::Api) -> bool> = library
            .get(b"clorus_bridge_init")
            .map_err(|e| format!("{} is no Rust bridge: {e}", bridge.dynamic_lib.display()))?;
        init(clorus_runtime::bridge::clorus_bridge_api())
    };
    if !accepted {
        return Err(format!(
            "{} was built for another Clorus runtime; delete it to rebuild",
            bridge.dynamic_lib.display()
        ));
    }
    Ok(LoadedBridge { _library: library })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path_crate(dir: &Path, source: &str) -> RustDependency {
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("Cargo.toml"), "[package]\nname = \"geometry\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").unwrap();
        fs::write(dir.join("src/lib.rs"), source).unwrap();
        RustDependency::from_spec(toml::Value::Table(
            [("path".to_string(), toml::Value::String(dir.to_string_lossy().into_owned()))].into_iter().collect(),
        ))
        .unwrap()
    }

    const ADAPTER: &str = r#"
#[no_mangle]
pub unsafe extern "C" fn clorus_test_area(w: clorus_interop::RawValue, h: clorus_interop::RawValue) -> clorus_interop::RawValue {
    clorus_interop::call(|| {
        use clorus_interop::IntoClorus;
        geometry::area(clorus_interop::arg(w)?, clorus_interop::arg(h)?).into_clorus()
    })
}
"#;

    type Adapter = unsafe extern "C" fn(clorus_interop::RawValue, clorus_interop::RawValue) -> clorus_interop::RawValue;

    fn call(bridge: &Bridge, w: i64, h: i64) -> i64 {
        let _loaded = load(bridge).expect("the bridge loads");
        let library = unsafe { libloading::Library::new(&bridge.dynamic_lib) }.unwrap();
        let adapter: libloading::Symbol<Adapter> = unsafe { library.get(b"clorus_test_area") }.unwrap();
        let (w, h) = (clorus_runtime::value::Value::long(w), clorus_runtime::value::Value::long(h));
        let raw = |v: *mut clorus_runtime::value::Value| clorus_interop::RawValue(v as *mut std::ffi::c_void);
        let result = unsafe { adapter(raw(w), raw(h)) }.0 as *mut clorus_runtime::value::Value;
        assert_eq!(unsafe { clorus_runtime::value::tag_of(result) }, clorus_runtime::value::ValueTag::Long);
        let n = unsafe { clorus_runtime::value::long_of(result) };
        for v in [w, h, result] {
            clorus_runtime::value::clorus_release(v);
        }
        n
    }

    #[test]
    fn builds_once_then_reuses_the_library_until_a_source_changes() {
        let dir = tempfile::tempdir().unwrap();
        let geometry = path_crate(&dir.path().join("geometry"), "pub fn area(w: i64, h: i64) -> i64 { w * h }\n");
        let mut spec = BridgeSpec::default();
        spec.dependencies.insert("geometry".into(), geometry);
        spec.adapters.insert("clorus_test_area".into(), ADAPTER.into());
        let target = dir.path().join("target");

        let first = build(&spec, &target, false).expect("the bridge builds");
        assert!(first.built);
        assert_eq!(call(&first, 6, 7), 42);

        let again = build(&spec, &target, false).unwrap();
        assert!(!again.built, "nothing changed: Cargo is not run");
        assert_eq!(again, Bridge { built: false, ..first.clone() });

        // The path dependency's source changes: rebuilt, beside the first.
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(dir.path().join("geometry/src/lib.rs"), "pub fn area(w: i64, h: i64) -> i64 { w * h * 2 }\n").unwrap();
        let changed = build(&spec, &target, false).unwrap();
        assert!(changed.built);
        assert_ne!(changed.dynamic_lib, first.dynamic_lib);
        assert!(first.dynamic_lib.is_file(), "the first library is kept for whoever loaded it");
        assert_eq!(call(&changed, 6, 7), 84);
    }

    #[test]
    fn an_adapter_rustc_rejects_is_reported_with_rustcs_error() {
        let dir = tempfile::tempdir().unwrap();
        let geometry = path_crate(&dir.path().join("geometry"), "pub fn area(w: i64, h: i64) -> i64 { w * h }\n");
        let mut spec = BridgeSpec::default();
        spec.dependencies.insert("geometry".into(), geometry);
        spec.adapters.insert("bad".into(), "#[no_mangle] pub extern \"C\" fn bad() { geometry::volume(); }".into());
        let error = build(&spec, &dir.path().join("target"), false).unwrap_err();
        assert!(error.contains("volume"), "{error}");
    }
}
