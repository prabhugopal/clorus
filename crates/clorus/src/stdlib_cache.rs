//! The startup standard library, kept as it loaded: the forms it compiled
//! to, in order, after macro expansion, and what loading it taught the
//! reader and the macro expander. Expanding the standard library is most
//! of what starting a program costs, and it gives the same forms every
//! time for the same sources and the same compiler, so a later run reads
//! them back and compiles them directly.
//!
//! An entry is keyed by the compiler binary and the startup sources; it
//! also records every file the load read, with a hash of its contents, and
//! is used only while all of them are unchanged. Writing an entry removes
//! the ones the same binary wrote before.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};

use clorus_codegen::NamespaceContext;
use clorus_syntax::Expr;
use serde::{Deserialize, Serialize};

/// Bump when what is stored changes meaning without the compiler binary
/// changing (it always changes with the compiler otherwise).
const FORMAT: u32 = 4;

/// The loaded standard library.
#[derive(Serialize, Deserialize)]
pub(crate) struct LoadedStdlib {
    /// The forms loaded, in load order.
    pub forms: Vec<CachedForm>,
    /// The macros defined, as `namespace/name`.
    pub macros: HashSet<String>,
    /// The vars defined, by namespace.
    pub vars: HashMap<String, HashSet<String>>,
    /// The private ones, as `namespace/name`.
    pub private: HashSet<String>,
    /// The namespaces loaded.
    pub loaded: HashSet<String>,
    /// The namespace `*ns*` names once the standard library has run.
    pub runtime_namespace: Option<String>,
    /// Every file the load read, with a hash of its contents.
    pub files: Vec<(PathBuf, String)>,
    /// After how many of `forms` each module the load added ended. Loading
    /// from this cache ends its modules there too: the load from source
    /// ended one wherever a macro had to run, and the machine code cached
    /// for a module is reused only by the same module.
    pub module_ends: Vec<usize>,
    /// The object cache key each of those modules had, so loading from
    /// this cache finds their machine code without hashing their IR.
    pub module_keys: Vec<crate::load::ModuleKey>,
    /// The numbers the next gensyms had once it loaded: a syntax-quote
    /// one (`x#`, numbered as the reader reads) and a `gensym` call's.
    /// Loading from this cache reads and expands nothing, so it restores
    /// them, and code loaded after it gets the names it got then.
    pub next_gensym_ids: (u64, u64),
    /// The compiler as it was after the last of its modules, with the
    /// forms each of them runs; none when its modules were not all keyed.
    pub snapshot: Option<StdlibSnapshot>,
}

/// What the compiler knew once the standard library's `modules` modules
/// were compiled, whose machine code is cached: a load restores it and
/// runs their forms instead of compiling them again.
#[derive(Serialize, Deserialize)]
pub(crate) struct StdlibSnapshot {
    pub modules: usize,
    /// The forms each of those modules runs, in order.
    pub forms: Vec<Vec<String>>,
    pub compiler: clorus_codegen::Snapshot,
}

/// A hash of `text`, as entries record the files they were loaded from.
pub(crate) fn content_hash(text: &str) -> String {
    blake3::hash(text.as_bytes()).to_hex().to_string()
}

/// A cache entry's name: the binary that wrote it, then its key.
pub(crate) struct Key {
    binary: String,
    sources: String,
}

/// One form as the program loaded it.
#[derive(Serialize, Deserialize)]
pub(crate) struct CachedForm {
    pub origin: PathBuf,
    pub location: String,
    pub namespace: NamespaceContext,
    pub expr: Expr,
}

/// The cache key of the standard library made of `sources` (path and
/// text, in load order), as this compiler loads it. None when the compiler
/// binary cannot be identified.
pub(crate) fn key(sources: &[(PathBuf, String)]) -> Option<Key> {
    let exe = std::env::current_exe().ok()?;
    let meta = std::fs::metadata(&exe).ok()?;
    let modified = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    let binary = blake3::hash(exe.as_os_str().as_encoded_bytes()).to_hex()[..16].to_string();
    let mut hasher = blake3::Hasher::new();
    hasher.update(&FORMAT.to_le_bytes());
    hasher.update(&meta.len().to_le_bytes());
    hasher.update(&modified.as_nanos().to_le_bytes());
    for (path, text) in sources {
        hasher.update(path.as_os_str().as_encoded_bytes());
        hasher.update(&(text.len() as u64).to_le_bytes());
        hasher.update(text.as_bytes());
    }
    Some(Key { binary, sources: hasher.finalize().to_hex().to_string() })
}

/// Past this, the least recently used entries are removed...
const TRIM_ABOVE: u64 = 64 << 20;
/// ...down to this.
const TRIM_TO: u64 = 32 << 20;

fn entry(dir: &Path, key: &Key) -> PathBuf {
    dir.join(format!("stdlib-{}-{}.bin", key.binary, key.sources))
}

/// The entry for `key`, if one was written and the files it was loaded
/// from are unchanged. An unreadable entry is a miss.
pub(crate) fn read(dir: &Path, key: &Key) -> Option<LoadedStdlib> {
    let path = entry(dir, key);
    let bytes = std::fs::read(&path).ok()?;
    let stdlib: LoadedStdlib = bincode::deserialize(&bytes).ok()?;
    let unchanged = stdlib
        .files
        .iter()
        .all(|(path, hash)| std::fs::read_to_string(path).is_ok_and(|text| content_hash(&text) == *hash));
    if !unchanged {
        return None;
    }
    // Used now: the least recently used entries are the ones trimmed.
    if let Ok(file) = std::fs::File::options().write(true).open(&path) {
        let _ = file.set_modified(std::time::SystemTime::now());
    }
    Some(stdlib)
}

/// Store `stdlib` as the entry for `key`, and remove the entries this
/// binary wrote before. Written whole, then renamed into place, so a
/// program starting meanwhile reads all of it or none.
pub(crate) fn write(dir: &Path, key: &Key, stdlib: &LoadedStdlib) -> Result<(), String> {
    let bytes = bincode::serialize(stdlib).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let target = entry(dir, key);
    let temporary = target.with_extension(format!("{}.tmp", std::process::id()));
    let mut file = std::fs::File::create(&temporary).map_err(|e| e.to_string())?;
    file.write_all(&bytes).map_err(|e| e.to_string())?;
    drop(file);
    std::fs::rename(&temporary, &target).map_err(|e| e.to_string())?;
    let prefix = format!("stdlib-{}-", key.binary);
    for old in std::fs::read_dir(dir).map_err(|e| e.to_string())?.flatten() {
        let path = old.path();
        let name = old.file_name();
        let name = name.to_string_lossy();
        if path != target && name.starts_with(&prefix) && name.ends_with(".bin") {
            let _ = std::fs::remove_file(path);
        }
    }
    // Entries of other compiler builds stay, for each to start fast, but
    // only so many: the least recently used go first.
    crate::toolchain::trim_cache(dir, is_entry, TRIM_ABOVE, TRIM_TO);
    Ok(())
}

/// Whether `path` is an entry (not a file being written).
fn is_entry(path: &Path) -> bool {
    path.file_name().is_some_and(|name| {
        let name = name.to_string_lossy();
        name.starts_with("stdlib-") && name.ends_with(".bin")
    })
}

/// The entries in `cache`, as `clorus cache` reports them.
pub(crate) fn area(cache: &Path) -> crate::toolchain::CacheArea {
    crate::toolchain::file_area("stdlib", cache.to_path_buf(), "entries", is_entry, TRIM_ABOVE, TRIM_TO)
}
