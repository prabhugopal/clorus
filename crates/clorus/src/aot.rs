//! Ahead-of-time object files, kept between builds.
//!
//! A build compiles each source file's forms into a module of its own (see
//! `clorus build`), and optimizing and generating machine code for them is
//! nearly all a build costs: the standard library alone is most of it. A
//! module whose IR is unchanged, as the compiler emitted it, has the same
//! object file as before, so it is generated once and reused: a build then
//! generates code only for the files that changed.
//!
//! An entry is keyed by the module's bitcode and by everything else its
//! object depends on: the compiler binary, the target and the optimization
//! passes.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use inkwell::module::Module;
use inkwell::passes::PassBuilderOptions;
use inkwell::targets::{FileType, TargetMachine};

/// Past this, the least recently used objects are removed...
const TRIM_ABOVE: u64 = 1 << 30;
/// ...down to this.
const TRIM_TO: u64 = 512 << 20;

/// Whether `path` is a cached object (not one being written).
fn is_object(path: &std::path::Path) -> bool {
    path.extension().is_some_and(|e| e == "o")
}

/// The objects in `cache`, as `clorus cache` reports them.
pub(crate) fn area(cache: &std::path::Path) -> crate::toolchain::CacheArea {
    crate::toolchain::file_area("aot", cache.join("aot"), "objects", is_object, TRIM_ABOVE, TRIM_TO)
}

/// Generates the object files of a build's modules, reusing cached ones.
pub struct ObjectCompiler<'a> {
    target: &'a TargetMachine,
    passes: &'a str,
    /// Where objects are cached, with the part of their key that is the
    /// same for every module: None when there is no cache directory.
    cache: Option<(PathBuf, blake3::Hasher)>,
}

impl<'a> ObjectCompiler<'a> {
    /// Objects for `target`, optimized with the pass pipeline `passes`.
    pub fn new(target: &'a TargetMachine, passes: &'a str) -> Self {
        let cache = crate::toolchain::cache_dir().map(|dir| dir.join("aot")).zip(compiler_key(target, passes));
        if let Some((dir, _)) = &cache {
            crate::toolchain::trim_cache(dir, is_object, TRIM_ABOVE, TRIM_TO);
        }
        ObjectCompiler { target, passes, cache }
    }

    /// The object file of `module`: the cached one when its IR is
    /// unchanged, else generated (and cached), or written to `fallback`
    /// when there is no cache. Whether it was cached is the second value.
    /// The module is optimized when its object is generated.
    pub fn object(&self, module: &Module, fallback: &Path) -> Result<(PathBuf, bool), String> {
        module.verify().map_err(|e| format!("LLVM module verification failed: {}", e.to_string_lossy()))?;
        let Some((dir, key)) = &self.cache else {
            self.generate(module, fallback)?;
            return Ok((fallback.to_path_buf(), false));
        };
        let mut key = key.clone();
        key.update(module.write_bitcode_to_memory().as_slice());
        let path = dir.join(format!("{}.o", key.finalize().to_hex()));
        if path.is_file() {
            // Used now, so trimming keeps it longest.
            let _ = std::fs::File::options().append(true).open(&path).and_then(|f| f.set_modified(SystemTime::now()));
            return Ok((path, true));
        }
        std::fs::create_dir_all(dir).map_err(|e| format!("Failed to create {}: {e}", dir.display()))?;
        // Written whole, then renamed into place: a build running at the
        // same time never sees part of an object.
        let partial = dir.join(format!("{}.{}.partial", path.file_stem().unwrap_or_default().to_string_lossy(), std::process::id()));
        self.generate(module, &partial)?;
        std::fs::rename(&partial, &path).map_err(|e| format!("Failed to cache {}: {e}", path.display()))?;
        Ok((path, false))
    }

    fn generate(&self, module: &Module, path: &Path) -> Result<(), String> {
        module
            .run_passes(self.passes, self.target, PassBuilderOptions::create())
            .map_err(|e| format!("Failed to optimize: {e}"))?;
        self.target
            .write_to_file(module, FileType::Object, path)
            .map_err(|e| format!("Failed to write object file {}: {e}", path.display()))
    }
}

/// What every object of a build depends on besides its module: the
/// compiler binary (its path, size and modification time), the target and
/// the passes.
fn compiler_key(target: &TargetMachine, passes: &str) -> Option<blake3::Hasher> {
    let exe = std::env::current_exe().ok()?;
    let meta = std::fs::metadata(&exe).ok()?;
    let modified = meta.modified().ok()?.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    let mut key = blake3::Hasher::new();
    key.update(exe.as_os_str().as_encoded_bytes());
    key.update(&meta.len().to_le_bytes());
    key.update(&modified.as_nanos().to_le_bytes());
    key.update(target.get_triple().as_str().to_bytes());
    key.update(target.get_cpu().to_bytes());
    key.update(target.get_feature_string().to_bytes());
    key.update(passes.as_bytes());
    Some(key)
}
