//! Building the bridge with Cargo: for the JIT, for an executable, and to
//! check probes; the cache keys that let a build be reused, and the files
//! it keeps.

use crate::*;

/// Build `spec`'s bridge in `target` (the project's target directory), or
/// reuse the last build when nothing it depends on changed: the adapters'
/// library, linking the dependency library, which is built once for the
/// project's dependencies.
pub fn build(spec: &BridgeSpec, target: &Path, verbose: bool) -> Result<Bridge, BuildError> {
    let dir = bridge_dir(target);
    let written = write_crate(spec, &dir)?;
    let key = cache_key(spec, &dir, &written.cargo_toml, &written.lib_rs)?;
    let (kept, deps) = (kept_library(&dir, &key), kept_deps(&dir, &written.deps_key));
    if kept.is_file() && deps.is_file() {
        if verbose {
            eprintln!("   Rust bridge {key}: current, Cargo not run");
        }
        return Ok(Bridge { dynamic_lib: kept, deps_lib: deps, built: false });
    }

    clorus::status::status("Compiling", format!("Rust bridge ({} adapters)", spec.adapters.len()));
    let output = cargo(spec, &dir, &["build", "--release", "--lib", "--features", "shared", "--message-format=json"])?;
    if !output.status.success() {
        return Err(rejected(&String::from_utf8_lossy(&output.stdout), &String::from_utf8_lossy(&output.stderr), &written.lib_rs, &written.lines));
    }
    let built_dir = dir.join("target/release");
    let (dynamic, built_deps) = (built_dir.join(dynamic_name(CRATE)), built_dir.join(dynamic_name(DEPS_CRATE)));
    for path in [&dynamic, &built_deps] {
        if !path.is_file() {
            return Err(format!("cargo built the Rust bridge but left no {}", path.display()).into());
        }
    }
    // The dependency library under the name it was linked as, where the
    // adapters' run path finds it; once, as a process may have it loaded.
    if !deps.is_file() {
        fs::create_dir_all(deps.parent().expect("kept libraries have a directory")).map_err(|e| BuildError::from(e.to_string()))?;
        copy_atomically(&built_deps, &deps)?;
    }
    let key = cache_key(spec, &dir, &written.cargo_toml, &written.lib_rs)?;
    let kept = kept_library(&dir, &key);
    fs::create_dir_all(kept.parent().expect("kept libraries have a directory")).map_err(|e| BuildError::from(e.to_string()))?;
    copy_atomically(&dynamic, &kept)?;
    Ok(Bridge { dynamic_lib: kept, deps_lib: deps, built: true })
}

/// Build `spec`'s bridge as a static library holding the project's crates
/// itself, for an executable to link (which has every call the program
/// makes, so no other library), or reuse the last such build.
pub fn build_static(spec: &BridgeSpec, target: &Path) -> Result<crate::native::StaticLibrary, BuildError> {
    let dir = bridge_dir(target);
    let written = write_crate(spec, &dir)?;
    let key = cache_key(spec, &dir, &written.cargo_toml, &written.lib_rs)?;
    let kept = kept_static(&dir, &key);
    let list = crate::native::list_file(&kept);
    if kept.is_file() && list.is_file() {
        let native = fs::read_to_string(&list).map_err(|e| BuildError::from(e.to_string()))?;
        return Ok(crate::native::StaticLibrary { path: kept, native: native.lines().map(str::to_string).collect() });
    }
    clorus::status::status("Compiling", format!("Rust bridge for the executable ({} adapters)", spec.adapters.len()));
    // `rustc` says what native libraries the crates need linked with it.
    let output = cargo(
        spec,
        &dir,
        &["rustc", "--release", "--lib", "--crate-type", "staticlib", "--message-format=json", "--", "--print", "native-static-libs"],
    )?;
    if !output.status.success() {
        return Err(rejected(&String::from_utf8_lossy(&output.stdout), &String::from_utf8_lossy(&output.stderr), &written.lib_rs, &written.lines));
    }
    let built = dir.join("target/release").join(format!("lib{CRATE}.a"));
    if !built.is_file() {
        return Err(format!("cargo built the Rust bridge but left no {}", built.display()).into());
    }
    fs::create_dir_all(kept.parent().expect("kept libraries have a directory")).map_err(|e| BuildError::from(e.to_string()))?;
    copy_atomically(&built, &kept)?;
    let native = crate::native::parse(&String::from_utf8_lossy(&output.stdout));
    fs::write(&list, native.join("\n")).map_err(|e| BuildError::from(e.to_string()))?;
    Ok(crate::native::StaticLibrary { path: kept, native })
}

/// The most probes one `rustc` is given (`CLORUS_PROBE_BATCH` overrides
/// it): its memory grows with the code it checks, so more are checked in
/// several runs. A `cargo check` is given as many for each part it is
/// split into (see `parallel`), each part's `rustc` no more than these.
pub(crate) const PROBE_BATCH: usize = 512;

/// The probe batch size: `CLORUS_PROBE_BATCH`, else `PROBE_BATCH`.
fn probe_batch() -> usize {
    std::env::var("CLORUS_PROBE_BATCH").ok().and_then(|n| n.parse().ok()).filter(|n| *n > 0).unwrap_or(PROBE_BATCH)
}

/// Type-check `probes` beside `spec`'s adapters: the probes `rustc`
/// rejects, with what it said of each. Checked in batches of at most
/// `probe_batch()` probes for each part a check is split into, so each
/// `rustc`'s memory stays bounded; a batch whose `rustc` was killed (as
/// for want of memory) is checked again as two halves, and an answer is
/// only ever what `rustc` said in full.
pub fn check(spec: &BridgeSpec, probes: &BTreeMap<String, String>, target: &Path) -> Result<BTreeMap<String, Rejected>, String> {
    let batch = probe_batch() * crate::parallel::most_parts();
    // A probe that is not Rust (a type in it made of what `rustc` said,
    // say) is rejected without asking: in a check, it could stop `rustc`
    // before it type-checks the others (an unclosed delimiter does), and
    // they would look accepted.
    let (probes, malformed) = well_formed(probes);
    let mut rejected: BTreeMap<String, Rejected> = malformed.into_iter().map(|name| (name.clone(), Rejected::malformed())).collect();
    for chunk in probes.chunks(batch.max(1)) {
        rejected.extend(check_halving(spec, chunk, target)?);
    }
    Ok(rejected)
}

/// The probes that are Rust, and the names of those that are not.
fn well_formed(probes: &BTreeMap<String, String>) -> (Vec<(&String, &String)>, Vec<&String>) {
    let (rust, not): (Vec<_>, Vec<_>) = probes.iter().partition(|(_, source)| syn::parse_file(source).is_ok());
    (rust, not.into_iter().map(|(name, _)| name).collect())
}

/// One batch, halved and checked again while its `rustc` is killed.
fn check_halving(spec: &BridgeSpec, probes: &[(&String, &String)], target: &Path) -> Result<BTreeMap<String, Rejected>, String> {
    match check_once(spec, probes, target)? {
        Checked::Said(rejected) => Ok(rejected),
        Checked::Killed if probes.len() > 1 => {
            let (first, second) = probes.split_at(probes.len() / 2);
            let mut rejected = check_halving(spec, first, target)?;
            rejected.extend(check_halving(spec, second, target)?);
            Ok(rejected)
        }
        Checked::Killed => Err("rustc was killed while checking one Rust call (out of memory?)".to_string()),
    }
}

/// The parts of a check of the bridge crate at its directory, removed
/// when the check is done with them.
struct Parts<'a>(&'a Path);

impl Drop for Parts<'_> {
    fn drop(&mut self) {
        crate::parallel::remove_parts(self.0);
    }
}

/// What one `cargo check` of a batch came to.
enum Checked {
    /// `rustc` ran to its end: the probes it rejected.
    Said(BTreeMap<String, Rejected>),
    /// `rustc` was killed by a signal before it said all it would.
    Killed,
}

fn check_once(spec: &BridgeSpec, probes: &[(&String, &String)], target: &Path) -> Result<Checked, String> {
    let dir = bridge_dir(target);
    fs::create_dir_all(dir.join("src")).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let mut adapters = spec.adapters.clone();
    adapters.extend(probes.iter().map(|(name, source)| ((*name).clone(), (*source).clone())));
    let probing = BridgeSpec { dependencies: spec.dependencies.clone(), adapters, registrations: Vec::new() };
    let Written { cargo_toml, lib_rs, lines, deps_key } = write_crate(&probing, &dir)?;
    let names: Vec<&String> = probes.iter().map(|(name, _)| *name).collect();
    let manifest = format!("{cargo_toml}\n{deps_key}");
    let recorded = || RECORDED.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    // Through the wrapper, a release build of which the bridge crate is
    // only type-checked (see `parallel`): run as Cargo last ran it for a
    // crate with this manifest, else by Cargo. Without the wrapper, a
    // `cargo check`.
    let probing = crate::parallel::probing(&dir, &lib_rs, &lines, &names)?;
    // Looked up apart: the lock is taken again to record a new run.
    let known = recorded().get(&dir).filter(|(of, _)| *of == manifest).map(|(_, run)| run.clone());
    let (output, direct) = match probing {
        Some(env) => match known {
            Some(run) => {
                let waiting = *WHILE_WAITING.read().unwrap_or_else(|poisoned| poisoned.into_inner());
                (run.run(&env, waiting).map_err(|e| cannot_run("rustc", &e)), true)
            }
            None => {
                let mut args = vec!["rustc", "--release", "--lib", "--message-format=json", "--"];
                args.extend(crate::parallel::PROBING_ARGS);
                let output = cargo_in(&spec.dependencies, &dir, &args, &env);
                if let Some(run) = crate::parallel::Recorded::read(&dir) {
                    recorded().insert(dir.clone(), (manifest.clone(), run));
                }
                (output, false)
            }
        },
        None => (cargo_in(&spec.dependencies, &dir, &["check", "--release", "--lib", "--message-format=json"], &[]), false),
    };
    // The parts are removed once what they said is read: a type too long
    // for `rustc` to print is in a file in a part's output directory.
    let _parts = Parts(&dir);
    // What a run without Cargo said of no probe (a dependency gone from
    // the build directory, say) is asked of Cargo, which builds again
    // what it must.
    let again = |error: String| {
        if direct {
            recorded().remove(&dir);
            return check_once(spec, probes, target);
        }
        Err(error)
    };
    let output = match output {
        Ok(output) => output,
        Err(error) => return again(error),
    };
    keep_probes(&lib_rs, &output.stdout);
    if output.status.success() {
        return Ok(Checked::Said(BTreeMap::new()));
    }
    if killed(&output.status, &String::from_utf8_lossy(&output.stderr)) {
        return Ok(Checked::Killed);
    }
    let error = rejected(&String::from_utf8_lossy(&output.stdout), &String::from_utf8_lossy(&output.stderr), &lib_rs, &lines);
    if error.adapters.is_empty() {
        return again(error.to_string());
    }
    Ok(Checked::Said(error.adapters.into_iter().filter(|(name, _)| probes.iter().any(|(probe, _)| *probe == name)).collect()))
}

/// How Cargo last ran `rustc` for a check of the bridge crate in each
/// directory, and the manifest (and dependency library) it had then: the
/// checks after it, of the same, run it so (see `parallel::Recorded`).
static RECORDED: std::sync::Mutex<BTreeMap<PathBuf, (String, crate::parallel::Recorded)>> = std::sync::Mutex::new(BTreeMap::new());

/// Whether Cargo, or the `rustc` it ran, was killed by a signal: Cargo by
/// its own signal, `rustc` by what Cargo says of it ("process didn't exit
/// successfully: ... (signal: 9, SIGKILL: kill)").
pub(crate) fn killed(status: &std::process::ExitStatus, stderr: &str) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if status.signal().is_some() {
            return true;
        }
    }
    stderr.lines().any(|line| (line.contains("didn't exit successfully") && line.contains("(signal: ")) || line.contains(crate::parallel::KILLED))
}

/// What a thread waiting for Cargo does meanwhile (see
/// `while_waiting_for_cargo`); None, it blocks.
static WHILE_WAITING: std::sync::RwLock<Option<fn()>> = std::sync::RwLock::new(None);

/// Have every thread that waits for Cargo call `waiting` over and over
/// until Cargo exits, instead of blocking: for a host whose thread must
/// keep working meanwhile (a GUI REPL's main thread, which keeps its
/// windows drawn). `waiting` returns after a short while each time, and
/// decides for itself what a thread that is not its own does (sleep).
/// None goes back to blocking.
pub fn while_waiting_for_cargo(waiting: Option<fn()>) {
    *WHILE_WAITING.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = waiting;
}

/// `command`'s output, as `Command::output` gives it, calling `waiting`
/// until it exits when there is one. Its output is read as it comes, on
/// threads of its own, so a full pipe never stops it.
pub(crate) fn output_while(command: &mut Command, waiting: Option<fn()>) -> std::io::Result<std::process::Output> {
    let Some(waiting) = waiting else { return command.output() };
    use std::process::Stdio;
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    fn read_all(pipe: Option<impl std::io::Read + Send + 'static>) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut read = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut read);
            }
            read
        })
    }
    let (stdout, stderr) = (read_all(child.stdout.take()), read_all(child.stderr.take()));
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        waiting();
    };
    Ok(std::process::Output {
        status,
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
    })
}

/// Run Cargo in the bridge crate at `dir`, its output under its own
/// directory (wherever the environment would put Cargo's: a
/// `CARGO_TARGET_DIR` of the user's, or of a build running Clorus). When
/// every dependency is a local crate, offline first, so a run whose crates
/// are all at hand never touches the network; again online when Cargo says
/// it needs to fetch one (a local crate's own dependencies).
pub(crate) fn cargo(spec: &BridgeSpec, dir: &Path, args: &[&str]) -> Result<std::process::Output, String> {
    cargo_with(&spec.dependencies, dir, args)
}

/// `cargo args…` in `dir`, for a bridge of `dependencies` (see [`cargo`]).
pub(crate) fn cargo_with(dependencies: &BTreeMap<String, RustDependency>, dir: &Path, args: &[&str]) -> Result<std::process::Output, String> {
    cargo_in(dependencies, dir, args, &[])
}

/// `cargo args…` as [`cargo_with`] runs it, with `env` set for it too.
fn cargo_in(dependencies: &BTreeMap<String, RustDependency>, dir: &Path, args: &[&str], env: &[(&str, std::ffi::OsString)]) -> Result<std::process::Output, String> {
    let run = |offline: bool| {
        // Cargo's own flags go before a `--`, after which are rustc's.
        let (own, passed) = args.split_at(args.iter().position(|a| *a == "--").unwrap_or(args.len()));
        let mut cargo = Command::new("cargo");
        cargo.args(own).current_dir(dir).envs(env.iter().map(|(k, v)| (k, v)));
        cargo.env("CARGO_TARGET_DIR", dir.join("target")).env_remove("CARGO_BUILD_TARGET_DIR");
        // What is compiled on the way, in one directory every project
        // shares (see `shared_build_dir`); else beside the output.
        match shared_build_dir() {
            Some(build) => cargo.env("CARGO_BUILD_BUILD_DIR", build),
            None => cargo.env_remove("CARGO_BUILD_BUILD_DIR"),
        };
        // Built for the macOS version the executable is linked for, C and
        // assembly in crates too (see `macos_deployment_target`).
        if let Some(version) = clorus::toolchain::macos_deployment_target() {
            cargo.env("MACOSX_DEPLOYMENT_TARGET", version);
        }
        if offline {
            cargo.arg("--offline");
        }
        cargo.args(passed);
        let waiting = *WHILE_WAITING.read().unwrap_or_else(|poisoned| poisoned.into_inner());
        output_while(&mut cargo, waiting).map_err(|e| cannot_run("cargo", &e))
    };
    if dependencies.values().all(|d| d.get_path().is_some()) {
        let output = run(true)?;
        if output.status.success() || !needs_network(&String::from_utf8_lossy(&output.stderr)) {
            return Ok(output);
        }
    }
    run(false)
}

/// A generation of the shared build directory past which a new one starts.
const BUILD_GENERATION_ABOVE: u64 = 8 << 30;

/// How long an older generation is kept after a build last used it, so a
/// build running beside one that starts a new generation is never left
/// without its directory.
const BUILD_GENERATION_KEPT: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// Where Cargo compiles a bridge's dependencies and the bridge, for every
/// project: Clorus's cache's `rust-build` (see
/// `clorus::toolchain::cache_dir`), so a project depending on a crate
/// another has built (gpui) checks and builds it as the other left it,
/// in seconds, and `rustc` holds no copy of it in memory. Cargo keys each
/// compiled crate by everything it is built with and locks the directory
/// while it builds. None when there is no cache.
///
/// The directory is in generations, each trimmed whole: once the newest
/// takes more than `BUILD_GENERATION_ABOVE`, builds start the next, and a
/// generation no build has used in `BUILD_GENERATION_KEPT` is removed.
/// Settled once a process.
pub(crate) fn shared_build_dir() -> Option<PathBuf> {
    static DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    DIR.get_or_init(|| clorus::toolchain::cache_dir().and_then(|cache| build_generation(&cache.join("rust-build"), BUILD_GENERATION_ABOVE, BUILD_GENERATION_KEPT))).clone()
}

/// The generation of the shared build directory at `root` to build in
/// (see `shared_build_dir`), marked used now, older unused ones removed:
/// a new one once the newest takes more than `above` bytes, and those no
/// build used in `kept` gone.
fn build_generation(root: &Path, above: u64, kept: std::time::Duration) -> Option<PathBuf> {
    let generations = || generations(root);
    let mut newest = generations().last().map_or(0, |(n, _)| *n);
    if generations().last().is_some_and(|(_, dir)| tree_size(dir) > above) {
        newest += 1;
    }
    let dir = root.join(newest.to_string());
    fs::create_dir_all(&dir).ok()?;
    fs::write(dir.join(USED), b"").ok()?;
    for (n, old) in generations() {
        if n != newest && stale(&old, kept) {
            let _ = fs::remove_dir_all(old);
        }
    }
    Some(dir)
}

/// The generations of the shared build directory at `root`, oldest first.
fn generations(root: &Path) -> Vec<(u64, PathBuf)> {
    let mut found: Vec<(u64, PathBuf)> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| Some((entry.file_name().to_str()?.parse().ok()?, entry.path())))
        .collect();
    found.sort();
    found
}

/// When a build last used the generation `dir`.
fn last_used(dir: &Path) -> Option<std::time::SystemTime> {
    fs::metadata(dir.join(USED)).and_then(|m| m.modified()).ok()
}

/// Whether the generation `dir`, not the newest, is removed: no build has
/// used it in `kept`.
fn stale(dir: &Path, kept: std::time::Duration) -> bool {
    last_used(dir).is_none_or(|t| t.elapsed().is_ok_and(|age| age > kept))
}

/// The shared build directory in `cache` (see `shared_build_dir`), as
/// `clorus cache` reports it: each generation, and the older ones its
/// trimming would remove now.
pub fn rust_build_area(cache: &Path) -> clorus::toolchain::CacheArea {
    let root = cache.join("rust-build");
    let found = generations(&root);
    let newest = found.last().map(|(n, _)| *n);
    let mut area = clorus::toolchain::CacheArea {
        name: "rust-build",
        bytes: 0,
        entries: found.len(),
        entry_kind: "generations",
        policy: format!(
            "a new generation past {}; an older one removed {} h after a build last used it",
            clorus::toolchain::size(BUILD_GENERATION_ABOVE),
            BUILD_GENERATION_KEPT.as_secs() / 3600
        ),
        parts: Vec::new(),
        stale: Vec::new(),
        stale_note: Some("the Rust crates in it are compiled again when a project next needs them".to_string()),
        dir: root,
    };
    for (n, dir) in found {
        let bytes = tree_size(&dir);
        area.bytes += bytes;
        let used = last_used(&dir).and_then(|t| t.elapsed().ok()).map_or("never used".to_string(), |age| format!("last used {}", clorus::toolchain::age(age)));
        let newest = Some(n) == newest;
        area.parts.push(format!("generation {n}  {}  {used}{}", clorus::toolchain::size(bytes), if newest { " (newest, in use)" } else { "" }));
        if !newest && stale(&dir, BUILD_GENERATION_KEPT) {
            area.stale.push((dir, bytes));
        }
    }
    area
}

/// The file whose time says when a build last used its generation.
const USED: &str = "used";

/// The bytes the files under `dir` take.
fn tree_size(dir: &Path) -> u64 {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| match entry.file_type() {
            Ok(t) if t.is_dir() => tree_size(&entry.path()),
            Ok(t) if t.is_file() => entry.metadata().map_or(0, |m| m.len()),
            _ => 0,
        })
        .sum()
}

/// Whether Cargo, run `--offline`, failed for want of what it would fetch.
pub(crate) fn needs_network(stderr: &str) -> bool {
    stderr.contains("--offline") || stderr.contains("offline mode")
}

/// The cache key of a build: what its library depends on.
pub(crate) fn cache_key(spec: &BridgeSpec, dir: &Path, cargo_toml: &str, lib_rs: &str) -> Result<String, String> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(dependencies_key(spec, dir, cargo_toml)?.as_bytes());
    hasher.update(lib_rs.as_bytes());
    Ok(hasher.finalize().to_hex()[..16].to_string())
}

/// What a build depends on besides its adapters: the dependencies (their
/// specs, the lock file, the sources of every local package they reach),
/// the boundary crate, the Rust compiler and the bridge ABI. What `rustc`
/// settled holds while this does.
pub(crate) fn dependencies_key(spec: &BridgeSpec, dir: &Path, cargo_toml: &str) -> Result<String, String> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(format!("bridge-abi {}\n", clorus_interop::ABI_VERSION).as_bytes());
    hasher.update(rust_compiler_version(dir)?.as_bytes());
    hasher.update(unlocated(spec, cargo_toml).as_bytes());
    if let Some(lock) = crate::layout::unlocated_lock(dir) {
        hasher.update(lock.as_bytes());
    }
    crate::local_packages::fingerprint(&spec.dependencies, dir, &mut hasher);
    // The boundary crate is a path dependency too: a Clorus whose
    // boundary changed rebuilds the bridge.
    hasher.update(b"clorus-interop");
    source_fingerprint(&clorus::toolchain::interop_crate_dir()?, &mut hasher);
    Ok(hasher.finalize().to_hex()[..16].to_string())
}

/// A manifest's text with where each path dependency is (its absolute
/// path) left out: the dependency is known by its name and its sources
/// (see `source_fingerprint`), so a copy of the project in another
/// directory keeps what was settled and built.
pub(crate) fn unlocated(spec: &BridgeSpec, manifest: &str) -> String {
    let mut text = manifest.to_string();
    for (name, dependency) in &spec.dependencies {
        if let Some(path) = dependency.get_path() {
            let written = toml::Value::String(path.to_string()).to_string();
            text = text.replace(&written, &format!("\"<path of {name}>\""));
        }
    }
    text
}

/// Why `tool` (`cargo`, `rustc`) did not run: when it is not installed,
/// what to install. Rust interop needs the Rust toolchain; nothing else in
/// Clorus does.
pub fn cannot_run(tool: &str, error: &std::io::Error) -> String {
    if error.kind() == std::io::ErrorKind::NotFound {
        format!(
            "calling Rust needs Cargo and rustc, and `{tool}` is not installed (or not on PATH): \
             install them with rustup, from https://rustup.rs"
        )
    } else {
        format!("cannot run {tool}: {error}")
    }
}

/// The Rust compiler's version, as `rustc -vV` reports it: a bridge built
/// by another compiler is rebuilt. It runs in `dir`, where the build runs,
/// so rustup picks the toolchain the build uses (and the process's own
/// directory may be gone).
pub(crate) fn rust_compiler_version(dir: &Path) -> Result<String, String> {
    let output = Command::new("rustc").arg("-vV").current_dir(dir).output().map_err(|e| cannot_run("rustc", &e))?;
    if !output.status.success() {
        return Err(format!("rustc -vV failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// What a path dependency's build depends on: every file under it but its
/// own build output, by name and content. Content, not modification time,
/// so a copy of the project, a fresh clone or a restored cache keeps what
/// was settled and built from the same sources.
pub(crate) fn source_fingerprint(root: &Path, hasher: &mut blake3::Hasher) {
    let mut files = Vec::new();
    collect_files(root, root, &mut files);
    files.sort();
    for (relative, path) in files {
        hasher.update(relative.as_bytes());
        match fs::read(&path) {
            Ok(content) => {
                hasher.update(&(content.len() as u64).to_le_bytes());
                hasher.update(&content);
            }
            // Unreadable now, it may be readable later: a key no content has.
            Err(_) => {
                hasher.update(&u64::MAX.to_le_bytes());
            }
        }
    }
}

/// The files under `dir` but build output (`target`) and `.git`: each by
/// its path relative to `root`, and its path.
pub(crate) fn collect_files(root: &Path, dir: &Path, files: &mut Vec<(String, PathBuf)>) {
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
            let relative = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().into_owned();
            files.push((relative, path));
        }
    }
}

/// Where the build with `key` keeps its library, for the JIT.
pub(crate) fn kept_library(dir: &Path, key: &str) -> PathBuf {
    dir.join("lib").join(dynamic_name(&format!("{CRATE}_{key}")))
}

/// Where the static build with `key` keeps its library, for an executable.
pub(crate) fn kept_static(dir: &Path, key: &str) -> PathBuf {
    dir.join("lib").join(format!("lib{CRATE}_{key}.a"))
}

/// The dependency library's name for dependencies of `deps_key`, which it
/// is linked as: a library of other dependencies is another library.
pub(crate) fn deps_stem(deps_key: &str) -> String {
    format!("{DEPS_CRATE}_{deps_key}")
}

/// Where the dependency library of `deps_key` is kept, which the adapters'
/// run path names.
pub(crate) fn kept_deps_dir(dir: &Path, deps_key: &str) -> PathBuf {
    dir.join("lib").join(format!("deps-{deps_key}"))
}

pub(crate) fn kept_deps(dir: &Path, deps_key: &str) -> PathBuf {
    kept_deps_dir(dir, deps_key).join(dynamic_name(&deps_stem(deps_key)))
}

pub(crate) fn dynamic_name(stem: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("lib{stem}.dylib")
    } else if cfg!(windows) {
        format!("{stem}.dll")
    } else {
        format!("lib{stem}.so")
    }
}

/// Copy `from` to `to` so that a reader never sees half a file.
pub(crate) fn copy_atomically(from: &Path, to: &Path) -> Result<(), String> {
    let partial = to.with_extension("partial");
    fs::copy(from, &partial).map_err(|e| format!("cannot copy {}: {e}", from.display()))?;
    fs::rename(&partial, to).map_err(|e| format!("cannot write {}: {e}", to.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shared_build_directory_starts_a_generation_when_full_and_drops_unused_ones() {
        let root = tempfile::tempdir().unwrap();
        let day = std::time::Duration::from_secs(24 * 60 * 60);
        let first = build_generation(root.path(), 100, day).unwrap();
        assert_eq!(first, root.path().join("0"));
        // Used again while it holds no more than the limit.
        fs::write(first.join("crate.rlib"), [0u8; 50]).unwrap();
        assert_eq!(build_generation(root.path(), 100, day).unwrap(), first);
        // Past it, builds start the next; the full one is kept a while.
        fs::write(first.join("other.rlib"), [0u8; 100]).unwrap();
        let second = build_generation(root.path(), 100, day).unwrap();
        assert_eq!(second, root.path().join("1"));
        assert!(first.exists());
        // Unused that long, it is removed; the newest never is.
        let old = std::time::SystemTime::now() - 2 * day;
        fs::File::options().write(true).open(first.join(USED)).unwrap().set_modified(old).unwrap();
        fs::File::options().write(true).open(second.join(USED)).unwrap().set_modified(old).unwrap();
        assert_eq!(build_generation(root.path(), 100, day).unwrap(), second);
        assert!(!first.exists());
        assert!(second.exists());
    }

    #[test]
    fn the_shared_build_directory_reports_what_its_trimming_would_remove() {
        let cache = tempfile::tempdir().unwrap();
        let root = cache.path().join("rust-build");
        let day = std::time::Duration::from_secs(24 * 60 * 60);
        for (n, bytes, used) in [(0, 300, 2 * day), (1, 200, day / 2), (2, 100, 3 * day)] {
            let dir = root.join(n.to_string());
            fs::create_dir_all(dir.join("release")).unwrap();
            fs::write(dir.join("release/crate.rlib"), vec![0u8; bytes]).unwrap();
            fs::write(dir.join(USED), b"").unwrap();
            fs::File::options().write(true).open(dir.join(USED)).unwrap().set_modified(std::time::SystemTime::now() - used).unwrap();
        }
        let area = rust_build_area(cache.path());
        assert_eq!((area.entries, area.bytes), (3, 600));
        // The old unused one only: not one used within the day, and never
        // the newest, however long unused.
        assert_eq!(area.stale, vec![(root.join("0"), 300)]);
        assert_eq!(area.parts.len(), 3);
        assert!(area.parts[2].ends_with("(newest, in use)"), "{:?}", area.parts);
    }

    /// Waiting for a command with something to do meanwhile gives what
    /// `Command::output` gives, and does it while the command runs.
    #[cfg(unix)]
    #[test]
    fn output_while_waiting_is_the_commands_output() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        fn waiting() {
            CALLS.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        // More than a pipe holds, on both streams, so nothing is read only
        // at the end.
        let script = "i=0; while [ $i -lt 20000 ]; do echo out$i; echo err$i >&2; i=$((i+1)); done; sleep 0.1; exit 3";
        let plain = Command::new("sh").args(["-c", script]).output().unwrap();
        let waited = output_while(Command::new("sh").args(["-c", script]), Some(waiting)).unwrap();
        assert_eq!(waited.status.code(), Some(3));
        assert_eq!(waited.stdout, plain.stdout);
        assert_eq!(waited.stderr, plain.stderr);
        assert!(CALLS.load(Ordering::SeqCst) > 0);
    }

    fn exited(code: i32) -> std::process::ExitStatus {
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            std::process::ExitStatus::from_raw(code << 8)
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::ExitStatusExt;
            std::process::ExitStatus::from_raw(code as u32)
        }
    }

    /// A local crate is known by its files' names and contents: a copy
    /// made later is the same crate, an edit or a new file is not, and its
    /// build output is no part of it.
    #[test]
    fn a_local_crate_is_known_by_its_contents() {
        let fingerprint = |root: &Path| {
            let mut hasher = blake3::Hasher::new();
            source_fingerprint(root, &mut hasher);
            hasher.finalize()
        };
        let dir = tempfile::tempdir().unwrap();
        let (one, two) = (dir.path().join("one"), dir.path().join("two"));
        for root in [&one, &two] {
            fs::create_dir_all(root.join("src")).unwrap();
            fs::write(root.join("Cargo.toml"), "[package]\nname = \"geo\"\n").unwrap();
        }
        fs::write(one.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(two.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
        assert_eq!(fingerprint(&one), fingerprint(&two));
        fs::create_dir_all(two.join("target")).unwrap();
        fs::write(two.join("target/out"), "built").unwrap();
        assert_eq!(fingerprint(&one), fingerprint(&two));
        fs::write(two.join("src/lib.rs"), "pub fn g() {}\n").unwrap();
        assert_ne!(fingerprint(&one), fingerprint(&two));
        fs::write(two.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
        fs::write(two.join("src/more.rs"), "").unwrap();
        assert_ne!(fingerprint(&one), fingerprint(&two));
    }

    #[test]
    fn a_probe_that_is_not_rust_is_not_checked_with_the_others() {
        let probes = BTreeMap::from([
            ("good".to_string(), "fn good() { let _ = std::cmp::max(1, 2); }\n".to_string()),
            ("bad".to_string(), "fn bad() { let _ = never::<Foo{>(); }\n".to_string()),
        ]);
        let (rust, not) = well_formed(&probes);
        assert_eq!(rust.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), vec!["good"]);
        assert_eq!(not, vec!["bad"]);
        assert!(crate::ways::rules_out(&Rejected::malformed()));
    }

    #[test]
    fn a_rustc_killed_under_cargo_is_told_from_one_that_said_its_errors() {
        let said_errors = "error: could not compile `clorus_bridge` (lib) due to 3 previous errors\n";
        let killed_rustc = "error: could not compile `clorus_bridge` (lib)\n\nCaused by:\n  process didn't exit successfully: `rustc --crate-name clorus_bridge ...` (signal: 9, SIGKILL: kill)\n";
        assert!(!killed(&exited(101), said_errors));
        assert!(killed(&exited(101), killed_rustc));
    }

    #[cfg(unix)]
    #[test]
    fn cargo_killed_itself_is_killed() {
        use std::os::unix::process::ExitStatusExt;
        assert!(killed(&std::process::ExitStatus::from_raw(9), ""));
    }
}
