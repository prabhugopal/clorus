//! The machine code the JIT generates, kept between runs (see
//! native/object_cache.cpp). Generating code for the standard library is
//! most of what starting a program costs once its forms are cached; a
//! module whose LLVM IR is unchanged reuses the object generated for it
//! before.
//!
//! Entries are keyed by each module's bitcode and by this cache's key: the
//! compiler binary, the host CPU and its features, and the optimization
//! level, everything else code generation depends on.

use std::ffi::{c_char, c_void, CString};
use std::path::Path;
use std::time::SystemTime;

use inkwell::execution_engine::ExecutionEngine;
use inkwell::targets::TargetMachine;
use inkwell::OptimizationLevel;
use inkwell::module::Module;
use llvm_sys::execution_engine::LLVMExecutionEngineRef;
use llvm_sys::prelude::LLVMModuleRef;

unsafe extern "C" {
    fn clorus_object_cache_attach(engine: LLVMExecutionEngineRef, dir: *const c_char, key: *const c_char) -> *mut c_void;
    fn clorus_object_cache_prepare(cache: *mut c_void, module: LLVMModuleRef) -> bool;
    fn clorus_object_cache_free(cache: *mut c_void);
}

/// Past this, the least recently used entries are removed...
const TRIM_ABOVE: u64 = 512 << 20;
/// ...down to this.
const TRIM_TO: u64 = 256 << 20;

/// An engine's object cache. Must outlive the engine.
pub(crate) struct ObjectCache(*mut c_void);

impl ObjectCache {
    /// Give `engine` an object cache in the compiler's cache directory, if
    /// there is one and the compiler binary can be identified.
    /// `level` and `optimizations` are how its modules are compiled, part
    /// of what an entry was made from.
    pub(crate) fn attach(engine: &ExecutionEngine, level: OptimizationLevel, optimizations: &str) -> Option<Self> {
        let dir = crate::toolchain::cache_dir()?.join("objects");
        let key = format!("{}|{optimizations}", key(level)?);
        trim(&dir);
        let dir = CString::new(dir.to_str()?).ok()?;
        let key = CString::new(key).ok()?;
        // SAFETY: `engine` is an MCJIT engine; the cache is freed only when
        // this is dropped, after the engine (see `Loader`).
        let cache = unsafe { clorus_object_cache_attach(engine.as_mut_ptr(), dir.as_ptr(), key.as_ptr()) };
        Some(ObjectCache(cache))
    }
}

impl ObjectCache {
    /// Key `module` by its IR as the compiler emitted it, before it is
    /// optimized. Whether its object is cached: optimizing it is then
    /// wasted work, as the JIT loads the cached object instead.
    pub(crate) fn prepare(&self, module: &Module) -> bool {
        // SAFETY: a live cache and module; the cache only reads the module.
        unsafe { clorus_object_cache_prepare(self.0, module.as_mut_ptr()) }
    }
}

impl Drop for ObjectCache {
    fn drop(&mut self) {
        // SAFETY: made by `clorus_object_cache_attach`, freed once.
        unsafe { clorus_object_cache_free(self.0) }
    }
}

fn key(level: OptimizationLevel) -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let meta = std::fs::metadata(&exe).ok()?;
    let modified = meta.modified().ok()?.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    Some(format!(
        "{}|{}|{}|{}|{}|{:?}",
        exe.display(),
        meta.len(),
        modified.as_nanos(),
        TargetMachine::get_host_cpu_name().to_string_lossy(),
        TargetMachine::get_host_cpu_features().to_string_lossy(),
        level,
    ))
}

/// Keep `dir` under `TRIM_ABOVE`, removing the entries used least recently
/// (a hit refreshes an entry's time).
fn trim(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut objects: Vec<(SystemTime, u64, std::path::PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            meta.is_file().then(|| (meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), meta.len(), entry.path()))
        })
        .collect();
    let mut total: u64 = objects.iter().map(|(_, len, _)| len).sum();
    if total <= TRIM_ABOVE {
        return;
    }
    objects.sort();
    for (_, len, path) in objects {
        if total <= TRIM_TO {
            break;
        }
        if std::fs::remove_file(path).is_ok() {
            total -= len;
        }
    }
}
