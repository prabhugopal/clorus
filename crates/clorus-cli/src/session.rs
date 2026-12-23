//! The JIT session a project loads into: `run` loads its program there and
//! calls `-main`; `build` and `check` load it there too, as Clojure compiles
//! a namespace by loading it, so macros run and top-level forms take effect
//! before the program is compiled ahead of time.

use std::path::Path;

use clorus::program::Program;
use clorus_codegen::CodeGen;
use inkwell::context::Context;

use crate::manifest::Manifest;

/// A project's program in a JIT session.
pub struct Session<'ctx> {
    pub program: Program<'ctx>,
    /// What the program calls Rust through (see `bridge`), shared with the
    /// compiler's hook; a build ahead of time links the bridge it built.
    pub bridge: std::rc::Rc<std::cell::RefCell<crate::bridge::BridgeHost>>,
}

impl<'ctx> Session<'ctx> {
    /// A session with the project's dependencies loaded: its Clorus
    /// dependencies' sources on the source path
    /// (`dependency_dirs`, absolute; see `deps`), after its own source
    /// directories. The stdlib is loaded, as `clojure.core` always is in
    /// Clojure. Without a manifest (outside a project): the stdlib, and
    /// sources under the default source directory.
    pub fn start(
        context: &'ctx Context,
        manifest: Option<&Manifest>,
        dependency_dirs: &[String],
        verbose: bool,
    ) -> Result<Self, String> {
        // Make every runtime function reachable from this process, so the JIT
        // links against the one copy of the runtime's global state that this
        // binary's own code also uses.
        std::hint::black_box(clorus_runtime::keep_alive::retain_all_runtime_symbols());

        let name = manifest.map(|m| m.package.name.as_str()).unwrap_or("user");
        let codegen = CodeGen::new(context, name);

        let project_root = std::env::current_dir()
            .map_err(|e| format!("Failed to get current directory: {e}"))?;

        // Rust paths a program imports are called through the bridge, built
        // from the project's Rust dependencies as the program calls them.
        let dependencies = manifest
            .map(|m| m.rust_dependencies.iter().map(|(name, dep)| (name.clone(), dep.rebased(&project_root))).collect())
            .unwrap_or_default();
        let contracts = crate::bridge::interface::Contracts::load(&crate::bridge::interface::files(&dependencies, &project_root))?;
        let bridge = std::rc::Rc::new(std::cell::RefCell::new(
            crate::bridge::BridgeHost::new(dependencies, project_root.join(clorus::toolchain::project_target_dir()), verbose)
                .with_contracts(contracts),
        ));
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
        Ok(Self { program, bridge })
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
