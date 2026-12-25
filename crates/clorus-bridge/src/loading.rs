//! Loading a built bridge into the process: the project's crates once,
//! each build's adapters beside the last, none ever unloaded.

use crate::*;

/// A loaded bridge library: loaded for the life of the process, as values
/// of its types, functions it made and thread-locals it registered
/// destructors for (in code the adapters inline) outlive any one use.
pub struct LoadedBridge {
    pub(crate) _library: &'static libloading::Library,
}

/// Load `bridge`'s library into this process, its symbols visible to the
/// JIT, and hand it the runtime's table.
pub fn load(bridge: &Bridge) -> Result<LoadedBridge, String> {
    load_dependencies(&bridge.deps_lib)?;
    let library: &'static libloading::Library = Box::leak(Box::new(load_dynamic_library(&bridge.dynamic_lib)?));
    let accepted = unsafe {
        let init: libloading::Symbol<unsafe extern "C" fn(*const clorus_interop::Api) -> bool> = library
            .get(b"clorus_bridge_init")
            .map_err(|e| format!("{} is no Rust bridge: {e}", bridge.dynamic_lib.display()))?;
        init(clorus_runtime::bridge::clorus_bridge_api())
    };
    if !accepted {
        return Err(format!(
            "{} was built for another Clorus runtime; delete it to rebuild",
            bridge.dynamic_lib.display()
        ));
    }
    // The newest, once it accepted the runtime: the libraries loaded before
    // forward their calls to it.
    clorus_runtime::bridge::loaded_bridge(Box::new(move |symbol| unsafe {
        library
            .get::<*const std::ffi::c_void>(symbol.as_bytes())
            .map(|adapter| *adapter)
            .unwrap_or(std::ptr::null())
    }));
    Ok(LoadedBridge { _library: library })
}

/// Load the dependency library at `path`, once per process: every bridge
/// library loaded after links this one. Another (what it is built from
/// changed as the program ran: the project's crates, their versions, the
/// Rust compiler, or Clorus's interop crate) would be a second copy of
/// each crate, its statics and registrations included, so it is refused.
pub(crate) fn load_dependencies(path: &Path) -> Result<(), String> {
    static LOADED: std::sync::Mutex<Option<(PathBuf, libloading::Library)>> = std::sync::Mutex::new(None);
    let mut loaded = LOADED.lock().unwrap_or_else(|e| e.into_inner());
    match &*loaded {
        Some((at, _)) if at == path => Ok(()),
        Some(_) => Err("the Rust code this program links changed since it started (the project's crates, their versions, \
             the Rust compiler or Clorus's interop crate): restart it to use the new"
            .to_string()),
        None => {
            *loaded = Some((path.to_path_buf(), load_dynamic_library(path)?));
            Ok(())
        }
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
