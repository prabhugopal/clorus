//! The JIT session a project loads into: `run` loads its program there and
//! calls `-main`; `build` and `check` load it there too, as Clojure compiles
//! a namespace by loading it, so macros run and top-level forms take effect
//! before the program is compiled ahead of time.

use std::cell::Cell;
use std::mem::ManuallyDrop;
use std::ops::{Deref, DerefMut};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use clorus::program::Program;
use clorus_codegen::CodeGen;
use inkwell::context::Context;

use crate::manifest::Manifest;

/// Whether the process ends as soon as its command returns, as the clorus
/// binary's does (see `UntilExit`).
static PROCESS_ENDS_AFTER_COMMAND: AtomicBool = AtomicBool::new(false);

/// Declare that the process ends as soon as its command returns: what a
/// command that succeeded leaves to it (see `UntilExit`) is then freed by
/// the process's end. Called by the clorus binary before it runs a command.
pub fn end_process_after_command() {
    PROCESS_ENDS_AFTER_COMMAND.store(true, Ordering::Relaxed);
}

/// A value a command frees when it is dropped, as any other, unless the
/// command succeeded and left it to the process's end (`leave_to_exit`)
/// and the process ends as soon as the command returns (see
/// `end_process_after_command`). Freeing a session's compiler and JIT,
/// every module, its machine code and the LLVM context, is a tenth or more
/// of a short run, and ending the process gives the memory back anyway.
/// Nothing is written as they are freed: the object cache stores each
/// module's code as it is generated, and `*out*` is flushed by its own
/// guard. A command that fails, the REPL, and commands run in a
/// longer-lived process, such as a test's, free it as usual.
pub struct UntilExit<T> {
    value: ManuallyDrop<T>,
    left: Cell<bool>,
}

impl<T> UntilExit<T> {
    pub fn new(value: T) -> Self {
        UntilExit { value: ManuallyDrop::new(value), left: Cell::new(false) }
    }

    /// The command succeeded: leave this to the process's end to free.
    pub fn leave_to_exit(&self) {
        self.left.set(true);
    }
}

impl<T> Deref for UntilExit<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.value
    }
}

impl<T> DerefMut for UntilExit<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.value
    }
}

impl<T> Drop for UntilExit<T> {
    fn drop(&mut self) {
        if !(self.left.get() && PROCESS_ENDS_AFTER_COMMAND.load(Ordering::Relaxed)) {
            // SAFETY: dropped once, here; never used after.
            unsafe { ManuallyDrop::drop(&mut self.value) }
        }
    }
}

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
        let session = Self { program, bridge };
        // Installed once the standard library is loaded: the methods a
        // bridge registers are those the program's own code calls.
        session.program.codegen.borrow_mut().set_rust_bridge(session.bridge_hook());
        Ok(session)
    }

    /// The hook a compiler records the program's Rust calls through, adding
    /// them to the session's bridge. Every compiler of the program has it,
    /// the session's and a build's ahead of time alike, so both name each
    /// call (`open-window#7f7dea5a`, a call its closure settles) and each
    /// type implementing a Rust trait as the bridge registers them.
    pub fn bridge_hook<'c>(&self) -> clorus_codegen::codegen::RustBridgeHook<'c> {
        let bridge = self.bridge.clone();
        Box::new(move |calls| bridge.borrow_mut().add(calls))
    }
}

pub use clorus_bridge::load_dynamic_library;
