//! The machine code the JIT generates, kept between runs (see
//! native/object_cache.cpp). Generating code for the standard library is
//! most of what starting a program costs once its forms are cached; a
//! module whose LLVM IR is unchanged reuses the object generated for it
//! before.
//!
//! Entries are keyed by each module's bitcode and by this cache's key:
//! LLVM's version, the host CPU and its features, and the optimization
//! level, everything else code generation depends on. Not the compiler
//! binary: the IR names what it uses from the runtime (functions,
//! globals) and holds no address of it, so a rebuilt compiler emitting the
//! same IR for a module reuses its object, and one emitting other IR has
//! other keys.

use std::ffi::{c_char, c_void, CString};

use inkwell::execution_engine::ExecutionEngine;
use inkwell::targets::TargetMachine;
use inkwell::OptimizationLevel;
use inkwell::module::Module;
use llvm_sys::execution_engine::LLVMExecutionEngineRef;
use llvm_sys::prelude::LLVMModuleRef;

unsafe extern "C" {
    fn clorus_object_cache_attach(engine: LLVMExecutionEngineRef, dir: *const c_char, key: *const c_char) -> *mut c_void;
    fn clorus_object_cache_prepare(cache: *mut c_void, module: LLVMModuleRef) -> bool;
    fn clorus_object_cache_prepare_named(cache: *mut c_void, module: LLVMModuleRef, name: *const c_char) -> bool;
    fn clorus_object_cache_key(cache: *mut c_void, module: LLVMModuleRef, out: *mut c_char, size: usize) -> usize;
    fn clorus_object_cache_read(cache: *mut c_void, name: *const c_char) -> *mut c_void;
    fn clorus_engine_add_object(engine: LLVMExecutionEngineRef, object: *mut c_void);
    fn clorus_object_free(object: *mut c_void);
    fn clorus_object_cache_free(cache: *mut c_void);
}

/// Past this, the least recently used entries are removed...
const TRIM_ABOVE: u64 = 512 << 20;
/// ...down to this.
const TRIM_TO: u64 = 256 << 20;

/// The objects in `cache`, as `clorus cache` reports them.
pub(crate) fn area(cache: &std::path::Path) -> crate::toolchain::CacheArea {
    crate::toolchain::file_area("objects", cache.join("objects"), "objects", |_| true, TRIM_ABOVE, TRIM_TO)
}

/// An engine's object cache. Must outlive the engine.
pub(crate) struct ObjectCache(*mut c_void);

/// An object file read from the cache, not yet given to an engine.
pub(crate) struct CachedObject(*mut c_void);

impl CachedObject {
    /// Give this to `engine`, which keeps its code: its symbols resolve as
    /// a module's do.
    pub(crate) fn add_to(self, engine: &ExecutionEngine) {
        let object = std::mem::ManuallyDrop::new(self).0;
        // SAFETY: a read object, which the engine takes.
        unsafe { clorus_engine_add_object(engine.as_mut_ptr(), object) }
    }
}

impl Drop for CachedObject {
    fn drop(&mut self) {
        // SAFETY: a read object, not given to an engine.
        unsafe { clorus_object_free(self.0) }
    }
}

impl ObjectCache {
    /// Give `engine` an object cache in the compiler's cache directory, if
    /// there is one and the compiler binary can be identified.
    /// `level` and `optimizations` are how its modules are compiled, part
    /// of what an entry was made from.
    pub(crate) fn attach(engine: &ExecutionEngine, level: OptimizationLevel, optimizations: &str) -> Option<Self> {
        let dir = crate::toolchain::cache_dir()?.join("objects");
        let key = format!("{}|{optimizations}", key(level)?);
        crate::toolchain::trim_cache(&dir, |_| true, TRIM_ABOVE, TRIM_TO);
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

    /// Key `module` by `key`, one `key` gave for a module with the same IR,
    /// without hashing it; whether its object is cached.
    pub(crate) fn prepare_named(&self, module: &Module, key: &str) -> bool {
        let Ok(key) = CString::new(key) else { return self.prepare(module) };
        // SAFETY: a live cache and module, and a NUL-terminated name.
        unsafe { clorus_object_cache_prepare_named(self.0, module.as_mut_ptr(), key.as_ptr()) }
    }

    /// The cached object `key` names (a key `key` gave), read: none when it
    /// is not this cache's, not cached, or not an object file.
    pub(crate) fn read(&self, key: &str) -> Option<CachedObject> {
        let key = CString::new(key).ok()?;
        // SAFETY: a live cache and a NUL-terminated name.
        let object = unsafe { clorus_object_cache_read(self.0, key.as_ptr()) };
        (!object.is_null()).then_some(CachedObject(object))
    }

    /// The key `module` is prepared with, until its object is loaded or
    /// stored.
    pub(crate) fn key(&self, module: &Module) -> Option<String> {
        let mut out = [0u8; 256];
        // SAFETY: a live cache and module; `out` holds `out.len()` bytes.
        let len = unsafe { clorus_object_cache_key(self.0, module.as_mut_ptr(), out.as_mut_ptr().cast(), out.len()) };
        (len > 0).then(|| String::from_utf8_lossy(&out[..len]).into_owned())
    }
}

impl Drop for ObjectCache {
    fn drop(&mut self) {
        // SAFETY: made by `clorus_object_cache_attach`, freed once.
        unsafe { clorus_object_cache_free(self.0) }
    }
}

fn key(level: OptimizationLevel) -> Option<String> {
    let (major, minor, patch) = inkwell::support::get_llvm_version();
    Some(format!(
        "llvm {major}.{minor}.{patch}|{}|{}|{:?}",
        TargetMachine::get_host_cpu_name().to_string_lossy(),
        TargetMachine::get_host_cpu_features().to_string_lossy(),
        level,
    ))
}
