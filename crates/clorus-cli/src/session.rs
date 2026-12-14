//! The JIT session a project loads into: `run` loads its program there and
//! calls `-main`; `build` and `check` load it there too, as Clojure compiles
//! a namespace by loading it, so macros run and top-level forms take effect
//! before the program is compiled ahead of time.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use clorus::program::Program;
use clorus_codegen::CodeGen;
use inkwell::context::Context;

use crate::manifest::Manifest;
use crate::pack::ClipPackage;
use crate::rust_ffi::RustFfiProcessor;

/// A project's program in a JIT session, with the native libraries its code
/// calls kept loaded for as long as the session lives.
pub struct Session<'ctx> {
    pub program: Program<'ctx>,
    _libraries: Vec<libloading::Library>,
}

impl<'ctx> Session<'ctx> {
    /// A session with the project's dependencies loaded and initialized:
    /// Rust libraries, `.clip` packages (linked from their bitcode, then
    /// their init functions run), and the startup stdlib unless the manifest
    /// turns it off. Without a manifest (outside a project): the stdlib, and
    /// sources under the default source directory.
    pub fn start(
        context: &'ctx Context,
        manifest: Option<&Manifest>,
        clip_packages: &[ClipPackage],
        rust_ffi: Option<&RustFfiProcessor>,
        debug: bool,
    ) -> Result<Self, String> {
        // Make every runtime function reachable from this process, so the JIT
        // links against the one copy of the runtime's global state that this
        // binary's own code also uses.
        std::hint::black_box(clorus_runtime::keep_alive::retain_all_runtime_symbols());

        let mut libraries = Vec::new();
        for path in rust_ffi.map(|ffi| ffi.get_dynamic_lib_paths()).unwrap_or_default() {
            libraries.push(load_dynamic_library(&path)?);
            if debug {
                println!("   [DEBUG] Loaded Rust library: {}", path.display());
            }
        }

        let name = manifest.map(|m| m.package.name.as_str()).unwrap_or("user");
        let mut codegen = CodeGen::new(context, name);
        link_clip_bitcode(context, &mut codegen, clip_packages, debug)?;
        if let Some(rust_ffi) = rust_ffi {
            register_rust_libraries(&mut codegen, rust_ffi, debug);
        }

        let project_root = std::env::current_dir()
            .map_err(|e| format!("Failed to get current directory: {e}"))?;
        let precompiled: HashSet<String> = clip_packages.iter().map(|package| package.name.clone()).collect();
        let source_dirs = match manifest {
            Some(manifest) => manifest.source_dirs(),
            None => clorus::toolchain::DEFAULT_SOURCE_DIRS.iter().map(|d| d.to_string()).collect(),
        };
        let mut program = Program::new(codegen, project_root, source_dirs, precompiled)?;

        // Packages' top-level forms (protocol registrations and the like) run
        // before the program's.
        for package in clip_packages {
            let init = clip_init_function(&package.name);
            type InitFunc = unsafe extern "C" fn() -> *mut u8;
            let Program { codegen, loader, .. } = &mut program;
            let result = loader
                .run(codegen, &init, |init: InitFunc| unsafe { init() })
                .map_err(|e| format!("Failed to initialize package {}: {e}", package.name))?;
            clorus::load::Owned::new(result as *mut clorus_runtime::value::Value)
                .into_result()
                .map_err(|e| format!("Failed to initialize package {}: {e}", package.name))?;
        }

        if manifest.map_or(true, |m| m.build.stdlib) {
            program.load_stdlib()?;
        } else if debug {
            println!("   [DEBUG] Stdlib loading disabled (build.stdlib = false)");
        }
        Ok(Self { program, _libraries: libraries })
    }
}

/// The function that runs a `.clip` package's top-level forms.
pub fn clip_init_function(package: &str) -> String {
    format!("clorus_{}_init", package.replace('-', "_"))
}

/// Mark each package's namespaces as compiled already and link its bitcode
/// into the session's module, so the JIT can run its code.
fn link_clip_bitcode<'ctx>(
    context: &'ctx Context,
    codegen: &mut CodeGen<'ctx>,
    clip_packages: &[ClipPackage],
    debug: bool,
) -> Result<(), String> {
    for package in clip_packages {
        codegen.register_clip_namespace(&package.name);
        let bitcode: &PathBuf = package.bitcode_path.as_ref().ok_or_else(|| {
            format!(
                "Package {} v{} has no bitcode (lib/{}.bc); rebuild it with `clorus build` and `clorus pack`",
                package.name, package.version, package.name
            )
        })?;
        let bytes = fs::read(bitcode).map_err(|e| format!("Failed to read {}: {e}", bitcode.display()))?;
        let buffer = inkwell::memory_buffer::MemoryBuffer::create_from_memory_range(&bytes, "clip_bitcode");
        let module = inkwell::module::Module::parse_bitcode_from_buffer(&buffer, context)
            .map_err(|e| format!("Failed to parse the bitcode of package {}: {e}", package.name))?;
        codegen
            .get_module()
            .link_in_module(module)
            .map_err(|e| format!("Failed to link package {}: {e}", package.name))?;
        if debug {
            println!("   [DEBUG] Linked {} v{} from {}", package.name, package.version, bitcode.display());
        }
    }
    Ok(())
}

/// Tell the compiler the functions each Rust library exports.
pub fn register_rust_libraries(codegen: &mut CodeGen, rust_ffi: &RustFfiProcessor, debug: bool) {
    use clorus::codegen::{RustFunction, RustLibrary, RustParam};
    for library in &rust_ffi.libraries {
        let name = library.name.replace("_ffi", "").replace('_', "-");
        if debug {
            println!("   [DEBUG] Registering Rust library: {name} ({} functions)", library.functions.len());
        }
        codegen.register_rust_library(RustLibrary {
            name,
            functions: library
                .functions
                .iter()
                .map(|f| RustFunction {
                    name: f.name.clone(),
                    params: f
                        .params
                        .iter()
                        .map(|p| RustParam { name: p.name.clone(), type_name: p.type_name.clone() })
                        .collect(),
                    return_type: f.return_type.clone(),
                })
                .collect(),
        });
    }
}

/// Load a native library with its symbols visible to the JIT.
pub fn load_dynamic_library(path: &Path) -> Result<libloading::Library, String> {
    unsafe {
        #[cfg(unix)]
        {
            use libloading::os::unix::{Library, RTLD_GLOBAL, RTLD_NOW};
            Library::open(Some(path), RTLD_NOW | RTLD_GLOBAL)
                .map(|library| library.into())
                .map_err(|e| format!("Failed to load library {}: {e}", path.display()))
        }
        #[cfg(not(unix))]
        {
            libloading::Library::new(path).map_err(|e| format!("Failed to load library {}: {e}", path.display()))
        }
    }
}
