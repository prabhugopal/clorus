//! The JIT session a project loads into: `run` loads its program there and
//! calls `-main`; `build` and `check` load it there too, as Clojure compiles
//! a namespace by loading it, so macros run and top-level forms take effect
//! before the program is compiled ahead of time.

use std::path::Path;

use clorus::program::Program;
use clorus_codegen::CodeGen;
use inkwell::context::Context;

use crate::manifest::Manifest;
use crate::rust_ffi::RustFfiProcessor;

/// A project's program in a JIT session, with the native libraries its code
/// calls kept loaded for as long as the session lives.
pub struct Session<'ctx> {
    pub program: Program<'ctx>,
    /// What the program calls Rust through (see `bridge`), shared with the
    /// compiler's hook; a build ahead of time links the bridge it built.
    pub bridge: std::rc::Rc<std::cell::RefCell<crate::bridge::BridgeHost>>,
    _libraries: Vec<libloading::Library>,
}

impl<'ctx> Session<'ctx> {
    /// A session with the project's dependencies loaded: its Rust
    /// libraries, and its Clorus dependencies' sources on the source path
    /// (`dependency_dirs`, absolute; see `deps`), after its own source
    /// directories. The stdlib is loaded, as `clojure.core` always is in
    /// Clojure. Without a manifest (outside a project): the stdlib, and
    /// sources under the default source directory.
    pub fn start(
        context: &'ctx Context,
        manifest: Option<&Manifest>,
        dependency_dirs: &[String],
        rust_ffi: Option<&RustFfiProcessor>,
        verbose: bool,
    ) -> Result<Self, String> {
        // Make every runtime function reachable from this process, so the JIT
        // links against the one copy of the runtime's global state that this
        // binary's own code also uses.
        std::hint::black_box(clorus_runtime::keep_alive::retain_all_runtime_symbols());

        let mut libraries = Vec::new();
        for path in rust_ffi.map(|ffi| ffi.get_dynamic_lib_paths()).unwrap_or_default() {
            libraries.push(load_dynamic_library(&path)?);
            if verbose {
                eprintln!("   [DEBUG] Loaded Rust library: {}", path.display());
            }
        }

        let name = manifest.map(|m| m.package.name.as_str()).unwrap_or("user");
        let mut codegen = CodeGen::new(context, name);
        if let Some(rust_ffi) = rust_ffi {
            register_rust_libraries(&mut codegen, rust_ffi, verbose);
        }

        let project_root = std::env::current_dir()
            .map_err(|e| format!("Failed to get current directory: {e}"))?;

        // Rust paths a program imports are called through the bridge, built
        // from the project's Rust dependencies as the program calls them.
        let dependencies = manifest
            .map(|m| m.rust_dependencies.iter().map(|(name, dep)| (name.clone(), dep.rebased(&project_root))).collect())
            .unwrap_or_default();
        let bridge = std::rc::Rc::new(std::cell::RefCell::new(crate::bridge::BridgeHost::new(
            dependencies,
            project_root.join(clorus::toolchain::project_target_dir()),
            verbose,
        )));
        let mut source_dirs = match manifest {
            Some(manifest) => {
                crate::deps::warn_if_no_stdlib(manifest, Path::new("Clorus.toml"));
                manifest.source_dirs()
            }
            None => clorus::toolchain::DEFAULT_SOURCE_DIRS.iter().map(|d| d.to_string()).collect(),
        };
        source_dirs.extend(dependency_dirs.iter().cloned());
        let program = Program::new(codegen, project_root, source_dirs)?;
        program.load_stdlib()?;
        // Installed once the standard library is loaded: the methods a
        // bridge registers are those the program's own code calls.
        let hook = bridge.clone();
        program.codegen.borrow_mut().set_rust_bridge(Box::new(move |calls| hook.borrow_mut().add(calls)));
        Ok(Self { program, bridge, _libraries: libraries })
    }
}

/// Tell the compiler the functions each Rust library exports.
pub fn register_rust_libraries(codegen: &mut CodeGen, rust_ffi: &RustFfiProcessor, verbose: bool) {
    use clorus::codegen::{RustFunction, RustLibrary, RustParam};
    for library in &rust_ffi.libraries {
        let name = library.name.replace("_ffi", "").replace('_', "-");
        if verbose {
            eprintln!("   [DEBUG] Registering Rust library: {name} ({} functions)", library.functions.len());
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
