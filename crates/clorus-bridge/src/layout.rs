//! The bridge's two generated crates: the adapters' (`clorus_bridge`) and
//! the project's crates' (`clorus_deps`), their manifests, build scripts
//! and sources.

use crate::*;

/// `Cargo.toml` of the bridge crate.
/// The bridge crate as written: the text its build depends on (both
/// manifests), its `src/lib.rs` and the lines each adapter takes, and the
/// key of the dependency library it links.
pub(crate) struct Written {
    pub(crate) cargo_toml: String,
    pub(crate) lib_rs: String,
    pub(crate) lines: Vec<(usize, usize, String)>,
    pub(crate) deps_key: String,
}

/// Write the bridge crate for `spec` to `dir`: its manifest, build script
/// and `src/lib.rs`, and the dependency library's (`deps/`). What the
/// project's crates use (tokio, whose futures need its runtime; `Stream`;
/// serde) is what a resolution of them alone says (see `resolve_uses`).
pub(crate) fn write_crate(spec: &BridgeSpec, dir: &Path) -> Result<Written, String> {
    for src in [dir.join("src"), dir.join("deps/src")] {
        fs::create_dir_all(&src).map_err(|e| format!("cannot create {}: {e}", src.display()))?;
    }
    let uses = resolve_uses(spec, dir)?;
    let deps_toml = deps_cargo_toml(spec, uses)?;
    write_if_changed(&dir.join("deps/Cargo.toml"), &located(&deps_toml, dir))?;
    write_if_changed(&dir.join("deps/src/lib.rs"), &deps_lib_rs(spec))?;
    let deps_key = dependencies_key(spec, dir, &deps_toml)?;
    let libstd = toolchain_libraries(dir)?;
    let deps_name = dynamic_name(&deps_stem(&deps_key));
    let deps_linking = Linking { when: None, run_paths: std::slice::from_ref(&libstd), install_name: Some(&deps_name), lenient: true };
    write_if_changed(&dir.join("deps/build.rs"), &build_rs(&deps_linking))?;
    let cargo_toml = cargo_toml(spec, uses)?;
    let (lib_rs, lines) = lib_rs(spec, uses);
    write_if_changed(&dir.join("Cargo.toml"), &located(&cargo_toml, dir))?;
    let run_paths = [libstd, kept_deps_dir(dir, &deps_key)];
    let adapters_linking = Linking { when: Some("shared"), run_paths: &run_paths, install_name: None, lenient: false };
    write_if_changed(&dir.join("build.rs"), &build_rs(&adapters_linking))?;
    write_if_changed(&dir.join("src/lib.rs"), &lib_rs)?;
    Ok(Written { cargo_toml: format!("{cargo_toml}\n{deps_toml}"), lib_rs, lines, deps_key })
}

/// What the project's crates use, from `Cargo.lock` as resolving them
/// alone writes it: before the bridge turns on what it adds for them
/// (tokio's runtime), which would otherwise keep itself on. Resolved again
/// when the dependencies change, else as kept.
pub(crate) fn resolve_uses(spec: &BridgeSpec, dir: &Path) -> Result<Uses, String> {
    let plain = (cargo_toml(spec, Uses::default())?, deps_cargo_toml(spec, Uses::default())?);
    let stamp = blake3::hash(format!("{}\n{}", unlocated(spec, &plain.0), unlocated(spec, &plain.1)).as_bytes()).to_hex()[..16].to_string();
    let kept = dir.join(USES_FILE);
    if dir.join("Cargo.lock").is_file() {
        if let Some((_, uses)) = read_json::<(String, Uses)>(&kept).filter(|(at, _)| *at == stamp) {
            return Ok(uses);
        }
    }
    write_if_changed(&dir.join("Cargo.toml"), &located(&plain.0, dir))?;
    write_if_changed(&dir.join("deps/Cargo.toml"), &located(&plain.1, dir))?;
    write_if_changed(&dir.join("deps/src/lib.rs"), &deps_lib_rs(spec))?;
    if !dir.join("src/lib.rs").is_file() {
        write_if_changed(&dir.join("src/lib.rs"), &lib_rs(spec, Uses::default()).0)?;
    }
    // Resolves what the manifests say, keeping what the lock had of the rest.
    let output = cargo(spec, dir, &["metadata", "--format-version", "1"])?;
    if !output.status.success() {
        return Err(format!("cannot resolve the Rust dependencies: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    let lock = unlocated_lock(dir).ok_or("cannot read the bridge's Cargo.lock")?;
    let uses = Uses::of(&lock);
    write_json(&kept, &(stamp, uses));
    Ok(uses)
}

/// The package names, in Cargo's eyes, of the two crates generated in the
/// bridge directory `dir`: their names (`CRATE`, `DEPS_CRATE`) marked with
/// where they are. Cargo knows a package at the root of its workspace by
/// its name and path in it, the same in every project; and every project
/// builds in one directory (see `shared_build_dir`), where one project's
/// adapters would be taken for another's. Their libraries keep the plain
/// names (`[lib] name`).
fn located_names(dir: &Path) -> [(String, String); 2] {
    let at = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let mark = blake3::hash(at.to_string_lossy().as_bytes()).to_hex()[..12].to_string();
    [CRATE, DEPS_CRATE].map(|name| (format!("\"{name}\""), format!("\"{name}_{mark}\"")))
}

/// A generated manifest as it is written in `dir`: its package, and the
/// bridge's dependency on the dependency library, by located name (see
/// `located_names`). What the manifest says otherwise is as generated,
/// which keys what was settled and built.
pub(crate) fn located(manifest: &str, dir: &Path) -> String {
    let mut text = manifest.to_string();
    for (plain, at) in located_names(dir) {
        for key in ["[package]\nname = ", "package = "] {
            text = text.replace(&format!("{key}{plain}"), &format!("{key}{at}"));
        }
    }
    text
}

/// The bridge's `Cargo.lock` in `dir`, the generated packages by their
/// plain names (see `located_names`): what keys what was settled, the same
/// for a copy of the project anywhere.
pub(crate) fn unlocated_lock(dir: &Path) -> Option<String> {
    let mut lock = fs::read_to_string(dir.join("Cargo.lock")).ok()?;
    for (plain, at) in located_names(dir) {
        lock = lock.replace(&at, &plain);
    }
    Some(lock)
}

/// What the project's crates use, as `resolve_uses` last found it.
pub(crate) const USES_FILE: &str = "uses.json";

/// What the crates a program uses use, as their `Cargo.lock` says, which
/// the bridge supports when they do: tokio's runtime, which tokio's futures
/// need to run on; `futures-core`'s `Stream`, which the bridge returns as a
/// value Clorus walks as a seq (see `clorus_interop::streams`); serde,
/// whose data Clorus data passes as (see `clorus_interop::data`).
#[derive(Debug, Default, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Uses {
    pub(crate) tokio: bool,
    pub(crate) streams: bool,
    pub(crate) serde: bool,
}

impl Uses {
    pub(crate) fn of(lock: &str) -> Uses {
        Uses { tokio: depends_on(lock, "tokio"), streams: depends_on(lock, "futures-core"), serde: depends_on(lock, "serde") }
    }

    /// What the crates of the bridge built in `target` use, as resolving
    /// them found (see `resolve_uses`): nothing before its first build.
    pub(crate) fn in_target(target: &Path) -> Uses {
        read_json::<(String, Uses)>(&bridge_dir(target).join(USES_FILE)).map(|(_, uses)| uses).unwrap_or_default()
    }
}

/// Whether a package depends on the crate `name`, as a `Cargo.lock` says:
/// the bridge's own (whose dependencies are the project's), or any of its
/// crates; not the interop crate, whose dependencies are the bridge's,
/// turned on for what the project's crates use.
pub(crate) fn depends_on(lock: &str, name: &str) -> bool {
    let Ok(lock) = lock.parse::<toml::Table>() else { return false };
    let Some(packages) = lock.get("package").and_then(|p| p.as_array()) else { return false };
    let versioned = format!("{name} ");
    packages.iter().filter(|p| p.get("name").and_then(|n| n.as_str()) != Some("clorus-interop")).any(|p| {
        p.get("dependencies")
            .and_then(|d| d.as_array())
            .is_some_and(|ds| ds.iter().filter_map(|d| d.as_str()).any(|d| d == name || d.starts_with(&versioned)))
    })
}

/// The crate of the project's Rust dependencies: a Rust `dylib` the JIT
/// loads once per process, which each bridge library it loads links, so
/// each crate is there once, its statics and its load-time registrations
/// (a GUI toolkit's Objective-C classes) included, however many times the
/// bridge is rebuilt as the program grows.
pub(crate) const DEPS_CRATE: &str = "clorus_deps";

/// The bridge's dependencies, as both its crates depend on them alike (so
/// Cargo builds each once, and `rustc` links the adapters to the
/// dependency library's copy): the project's, and the interop crate with
/// what the project's crates use turned on (tokio's runtime, `Stream`,
/// serde).
pub(crate) fn dependencies_table(spec: &BridgeSpec, uses: Uses) -> Result<toml::Table, String> {
    let interop = clorus::toolchain::interop_crate_dir()?;
    let mut dependencies = toml::Table::new();
    for (name, dependency) in &spec.dependencies {
        dependencies.insert(name.clone(), dependency.cargo_spec());
    }
    let mut interop_spec = toml::Table::new();
    interop_spec.insert("path".into(), toml::Value::String(interop.to_string_lossy().into_owned()));
    let features: Vec<toml::Value> = [(uses.streams, "streams"), (uses.serde, "serde"), (uses.tokio, "tokio")]
        .iter()
        .filter(|(on, _)| *on)
        .map(|(_, f)| toml::Value::String(f.to_string()))
        .collect();
    if !features.is_empty() {
        interop_spec.insert("features".into(), toml::Value::Array(features));
    }
    dependencies.insert("clorus-interop".into(), toml::Value::Table(interop_spec));
    Ok(dependencies)
}

/// `[dependencies]` as a table of its own, so each dependency's keys stay
/// under it (`[dependencies.uuid]`), however Cargo spells the spec.
pub(crate) fn dependencies_section(dependencies: toml::Table) -> Result<String, String> {
    let mut manifest = toml::Table::new();
    manifest.insert("dependencies".into(), toml::Value::Table(dependencies));
    toml::to_string(&manifest).map_err(|e| format!("cannot write the bridge's dependencies: {e}"))
}

/// The bridge's `Cargo.toml`: a Rust `dylib` of the adapters, which, with
/// `shared` (as the JIT builds it), links the dependency library
/// (`DEPS_CRATE`, a member of its workspace); without, an executable's
/// static library holding the crates itself (see `build_static`).
pub(crate) fn cargo_toml(spec: &BridgeSpec, uses: Uses) -> Result<String, String> {
    let mut dependencies = dependencies_table(spec, uses)?;
    let mut deps_spec = toml::Table::new();
    deps_spec.insert("path".into(), toml::Value::String("deps".into()));
    deps_spec.insert("package".into(), toml::Value::String(DEPS_CRATE.into()));
    deps_spec.insert("optional".into(), toml::Value::Boolean(true));
    dependencies.insert(DEPS_CRATE.into(), toml::Value::Table(deps_spec));
    let dependencies = dependencies_section(dependencies)?;
    Ok(format!(
        "# Generated by clorus from Clorus.toml: edit that instead.\n\
         [package]\nname = \"{CRATE}\"\nversion = \"0.0.0\"\nedition = \"2021\"\npublish = false\n\n\
         # Not part of any Cargo workspace the project sits in; the dependency\n\
         # library (`deps`) is a member of its own.\n[workspace]\n\n\
         [lib]\nname = \"{CRATE}\"\ncrate-type = [\"dylib\"]\n\n\
         [features]\n# Linking the dependency library, as the JIT loads the bridge.\nshared = [\"dep:{DEPS_CRATE}\"]\n\n\
         [profile.release]\n# A panic is an exception Clorus catches, never an abort.\npanic = \"unwind\"\n\n\
         {dependencies}"
    ))
}

/// The dependency library's `Cargo.toml`.
pub(crate) fn deps_cargo_toml(spec: &BridgeSpec, uses: Uses) -> Result<String, String> {
    let dependencies = dependencies_section(dependencies_table(spec, uses)?)?;
    Ok(format!(
        "# Generated by clorus from Clorus.toml: edit that instead.\n\
         [package]\nname = \"{DEPS_CRATE}\"\nversion = \"0.0.0\"\nedition = \"2021\"\npublish = false\n\n\
         [lib]\nname = \"{DEPS_CRATE}\"\ncrate-type = [\"dylib\"]\n\n\
         {dependencies}"
    ))
}

/// What every Rust file Clorus generates allows: no lint in it is one its
/// user can act on, and a build with `-D warnings` in `RUSTFLAGS` (a CI's)
/// must still build it. An attribute in the crate outranks the flag.
const GENERATED_ALLOWS: &str = "#![allow(warnings, clippy::all)]\n";

/// The dependency library's `src/lib.rs`: each crate, so the library holds
/// it whole for the adapters to link.
pub(crate) fn deps_lib_rs(spec: &BridgeSpec) -> String {
    let mut out = format!("// Generated by clorus: the project's Rust crates, one copy per process.\n{GENERATED_ALLOWS}");
    for name in spec.dependencies.keys().map(|n| n.replace('-', "_")).chain(["clorus_interop".to_string()]) {
        out.push_str(&format!("pub extern crate {name};\n"));
    }
    out
}

/// How a crate's library is linked (see `build_rs`).
pub(crate) struct Linking<'a> {
    /// The Cargo feature it applies under (`shared`, for the adapters as
    /// the JIT loads them), or always.
    pub(crate) when: Option<&'a str>,
    /// Where the libraries it links are found when it is loaded: the
    /// toolchain's `libstd`, which a Rust dylib links, and the dependency
    /// library's directory.
    pub(crate) run_paths: &'a [PathBuf],
    /// The name the library is looked up by, for a library others link.
    pub(crate) install_name: Option<&'a str>,
    /// Whether a symbol its code names may be left to be found when it is
    /// loaded. A Rust `dylib` keeps all of every crate's code, used or not,
    /// and a crate may name a system library's functions in code its user
    /// never calls, relying on what links it to link that library (as gpui
    /// does for `io-surface`): the dependency library leaves those to the
    /// libraries loaded with it, as a Linux shared library does by default.
    pub(crate) lenient: bool,
}

/// A crate's `build.rs`, passing the link arguments `linking` says.
pub(crate) fn build_rs(linking: &Linking) -> String {
    let Linking { when, run_paths: dirs, install_name, lenient } = *linking;
    let mut args = Vec::new();
    if cfg!(target_os = "macos") && lenient {
        args.push("-Wl,-undefined,dynamic_lookup".to_string());
    }
    if cfg!(unix) {
        // Its calls are to its own code, never to another bridge library's
        // of the same name loaded before (ELF; Mach-O binds so already).
        if !cfg!(target_os = "macos") {
            args.push("-Wl,-Bsymbolic".to_string());
        }
        for dir in dirs {
            args.push(format!("-Wl,-rpath,{}", dir.display()));
        }
        match install_name {
            Some(name) if cfg!(target_os = "macos") => args.push(format!("-Wl,-install_name,@rpath/{name}")),
            Some(name) => args.push(format!("-Wl,-soname,{name}")),
            None => {}
        }
    }
    let lines: String = args.iter().map(|arg| format!("        println!(\"cargo:rustc-link-arg={}\");\n", arg.escape_default())).collect();
    let condition = match when {
        Some(feature) => format!("std::env::var_os(\"CARGO_FEATURE_{}\").is_some()", feature.to_uppercase()),
        None => "true".to_string(),
    };
    format!("// Generated by clorus.\n{GENERATED_ALLOWS}fn main() {{\n    if {condition} {{\n{lines}    }}\n}}\n")
}

/// Where the toolchain keeps its `libstd` for the host, which a Rust
/// `dylib` links.
pub(crate) fn toolchain_libraries(dir: &Path) -> Result<PathBuf, String> {
    let output = Command::new("rustc").args(["--print", "target-libdir"]).current_dir(dir).output().map_err(|e| cannot_run("rustc", &e))?;
    if !output.status.success() {
        return Err(format!("rustc --print target-libdir failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    Ok(PathBuf::from(String::from_utf8_lossy(&output.stdout).trim()))
}

/// `src/lib.rs` of the bridge crate: its initializer and the adapters, in
/// symbol order so the same adapters always make the same source; and the
/// lines each adapter takes (from 1), to tell which one `rustc` rejects.
pub(crate) fn lib_rs(spec: &BridgeSpec, uses: Uses) -> (String, Vec<(usize, usize, String)>) {
    let tokio = uses.tokio;
    let mut out = format!("// Generated by clorus: the adapters this program calls Rust through.\n{GENERATED_ALLOWS}\n");
    out.push_str(
        "// Clojure's functions on Rust values, as methods (`clorus_add`).\n\
         use clorus_interop::clojure::*;\n\n\
         // Loaded by the JIT, the project's crates are the library holding\n\
         // them, one per process, which every bridge library links.\n\
         #[cfg(feature = \"shared\")]\n\
         extern crate clorus_deps;\n\n\
         /// The generation this library is of (see `clorus_interop::forward!`).\n\
         static CLORUS_LOADED_AT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);\n\n\
         /// Called by the runtime when it loads this library, with the table\n\
         /// every adapter converts values through; false refuses a runtime of\n\
         /// another bridge ABI.\n\
         #[no_mangle]\n\
         pub unsafe extern \"C\" fn clorus_bridge_init(api: *const clorus_interop::Api) -> bool {\n    \
         if !clorus_interop::install(api) {\n        return false;\n    }\n    \
         CLORUS_LOADED_AT.store(clorus_interop::next_generation(), std::sync::atomic::Ordering::Release);\n",
    );
    if tokio {
        // Async calls on one tokio runtime, started when the first is made.
        out.push_str("    clorus_interop::run_on_tokio();\n");
    }
    for registration in &spec.registrations {
        out.push_str(&format!("    {registration}\n"));
    }
    out.push_str("    true\n}\n");
    let mut lines = Vec::new();
    for (symbol, adapter) in &spec.adapters {
        out.push('\n');
        let first = out.lines().count() + 1;
        out.push_str(adapter.trim_end());
        out.push('\n');
        lines.push((first, out.lines().count(), symbol.clone()));
    }
    (out, lines)
}

pub(crate) fn write_if_changed(path: &Path, text: &str) -> Result<(), String> {
    if fs::read_to_string(path).ok().as_deref() == Some(text) {
        return Ok(());
    }
    fs::write(path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The generated crates are their own packages in each directory, so
    /// projects sharing a build directory never take each other's; their
    /// lock reads the same anywhere.
    #[test]
    fn the_generated_crates_are_named_by_where_they_are() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let spec = BridgeSpec::default();
        let manifest = cargo_toml(&spec, Uses::default()).unwrap();
        let (in_a, in_b) = (located(&manifest, a.path()), located(&manifest, b.path()));
        assert_ne!(in_a, in_b);
        for text in [&in_a, &in_b] {
            assert!(!text.contains(&format!("[package]\nname = \"{CRATE}\"")) && !text.contains(&format!("package = \"{DEPS_CRATE}\"")), "{text}");
            assert!(text.contains(&format!("[lib]\nname = \"{CRATE}\"")), "{text}");
        }
        let deps = located(&deps_cargo_toml(&spec, Uses::default()).unwrap(), a.path());
        assert!(deps.contains(&format!("[lib]\nname = \"{DEPS_CRATE}\"")) && !deps.contains(&format!("[package]\nname = \"{DEPS_CRATE}\"")), "{deps}");
        let [(_, bridge), (_, library)] = located_names(a.path());
        let lock = format!("[[package]]\nname = {bridge}\ndependencies = [{library}]\n");
        fs::write(a.path().join("Cargo.lock"), &lock).unwrap();
        assert_eq!(unlocated_lock(a.path()).unwrap(), format!("[[package]]\nname = \"{CRATE}\"\ndependencies = [\"{DEPS_CRATE}\"]\n"));
    }

    /// Every Rust file Clorus generates allows lints, so a build with
    /// `-D warnings` (a CI's `RUSTFLAGS`) still builds it: an attribute
    /// written after the file's code, or none, would leave it to the flag.
    #[test]
    fn every_generated_file_allows_lints_ahead_of_its_code() {
        let spec = BridgeSpec::default();
        let linking = Linking { when: Some("shared"), run_paths: &[], install_name: None, lenient: false };
        for (file, source) in [("lib.rs", lib_rs(&spec, Uses::default()).0), ("deps", deps_lib_rs(&spec)), ("build.rs", build_rs(&linking))] {
            let code = source.lines().find(|l| !l.trim().is_empty() && !l.trim_start().starts_with("//"));
            assert_eq!(code, Some(GENERATED_ALLOWS.trim_end()), "{file}:\n{source}");
        }
    }
}
