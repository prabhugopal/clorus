//! Where source files are, for `clojure.repl/source`: a var's `:file` is
//! relative to the project it was loaded from or to the standard library's
//! directory (`clojure/core.clrs`), as Clojure's is relative to the
//! classpath. The program that loads them says which those are.

use std::path::{Path, PathBuf};
use std::sync::RwLock;

use crate::value::{Value, ValueTag};

static ROOTS: RwLock<Vec<PathBuf>> = RwLock::new(Vec::new());

/// The directories a relative `:file` is looked for in, in order.
pub fn set_roots(roots: Vec<PathBuf>) {
    *ROOTS.write().unwrap_or_else(|e| e.into_inner()) = roots;
}

/// The directories `set_roots` gave: those a program built ahead of time
/// looks in too, set by its `main` (see `clorus_set_source_roots`).
pub fn roots() -> Vec<PathBuf> {
    ROOTS.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// A program built ahead of time starts with the roots of the session that
/// built it: `roots`, a C string of paths one per line. Its sources are
/// found where they were when it was built, as `clorus run` finds them.
///
/// # Safety
///
/// `roots` is null or a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn clorus_set_source_roots(roots: *const std::os::raw::c_char) {
    if roots.is_null() {
        return;
    }
    let roots = unsafe { std::ffi::CStr::from_ptr(roots) }.to_string_lossy();
    set_roots(roots.lines().filter(|line| !line.is_empty()).map(PathBuf::from).collect());
}

/// The file `file` names: under the first root that has it, or `file`
/// itself (an absolute path, or one relative to the working directory),
/// if that is a file.
fn locate(file: &str) -> Option<PathBuf> {
    let path = Path::new(file);
    let roots = ROOTS.read().unwrap_or_else(|e| e.into_inner());
    roots
        .iter()
        .filter(|_| path.is_relative())
        .map(|root| root.join(path))
        .chain(std::iter::once(path.to_path_buf()))
        .find(|candidate| candidate.is_file())
}

/// `(__clorus_source_file file)`: the path of the source file a var's
/// `:file` names, nil when it is not found (the program was built where
/// its sources are not).
///
/// # Safety
///
/// `file` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_source_file(file: *mut Value) -> *mut Value {
    if file.is_null() || unsafe { crate::value::tag_of(file) } != ValueTag::String {
        return Value::nil();
    }
    match locate(unsafe { (*file).as_string() }) {
        Some(path) => Value::string(&path.to_string_lossy()),
        None => Value::nil(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_found_under_the_first_root_that_has_it() {
        let base = std::env::temp_dir().join(format!("clorus-sources-{}", std::process::id()));
        let (first, second) = (base.join("first"), base.join("second"));
        std::fs::create_dir_all(second.join("lib")).unwrap();
        std::fs::create_dir_all(&first).unwrap();
        std::fs::write(second.join("lib/a.clrs"), "(ns lib.a)").unwrap();
        set_roots(vec![first, second.clone()]);
        assert_eq!(locate("lib/a.clrs"), Some(second.join("lib/a.clrs")));
        assert_eq!(locate("lib/missing.clrs"), None);
        let absolute = second.join("lib/a.clrs");
        assert_eq!(locate(&absolute.to_string_lossy()), Some(absolute));
        std::fs::remove_dir_all(&base).unwrap();
    }
}
