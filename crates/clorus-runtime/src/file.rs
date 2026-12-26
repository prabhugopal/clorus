//! Files, as `clojure.java.io/file` makes them: a path, with the methods
//! Clojure code calls on Java's `File` (`.isDirectory`, `.listFiles`,
//! `.getName`, `.mkdirs`, `.delete`, ...). Two files are equal when their
//! paths are, and order by path; `str` of one is its path.

use crate::error::{self, Kind};
use crate::host::{host_value, int_arg, string_arg, HostObject};
use crate::value::Value;
use std::any::Any;
use std::cmp::Ordering;

pub struct File {
    path: String,
}

/// `path` as Java's File keeps it: repeated separators as one, and no
/// trailing separator except a root's.
fn normalized(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        if !(c == '/' && out.ends_with('/')) {
            out.push(c);
        }
    }
    if out.len() > 1 && out.ends_with('/') {
        out.pop();
    }
    out
}

/// The error Java's file streams raise for a file they cannot open:
/// `path (No such file or directory)`.
pub(crate) fn not_found(path: &str, e: &std::io::Error) -> *mut Value {
    error::raise_class("FileNotFoundException", &format!("{path} ({})", reason(e)))
}

/// What the OS says went wrong, without Rust's `(os error N)`.
fn reason(e: &std::io::Error) -> String {
    let text = e.to_string();
    match text.find(" (os error") {
        Some(end) => text[..end].to_string(),
        None => text,
    }
}

impl File {
    fn new(path: &str) -> File {
        File { path: normalized(path) }
    }

    /// The file `child` names in the directory `parent`, as Java's
    /// `new File(parent, child)`.
    fn child(parent: &str, child: &str) -> File {
        let parent = if parent.is_empty() { "/" } else { parent };
        File::new(&format!("{parent}/{child}"))
    }

    fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    /// Its parent's path: everything before the last separator, or None.
    fn parent(&self) -> Option<String> {
        match self.path.rfind('/') {
            Some(0) if self.path.len() > 1 => Some("/".to_string()),
            Some(0) | None => None,
            Some(i) => Some(self.path[..i].to_string()),
        }
    }

    fn is_absolute(&self) -> bool {
        self.path.starts_with('/')
    }

    fn absolute(&self) -> String {
        if self.is_absolute() {
            return self.path.clone();
        }
        let cwd = std::env::current_dir().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
        if self.path.is_empty() {
            cwd
        } else {
            normalized(&format!("{cwd}/{}", self.path))
        }
    }

    /// Its absolute path with `.` and `..` resolved, and links followed
    /// when it exists, as Java's `getCanonicalPath`.
    fn canonical(&self) -> String {
        if let Ok(path) = std::fs::canonicalize(&self.path) {
            return path.to_string_lossy().into_owned();
        }
        let mut parts: Vec<&str> = Vec::new();
        let absolute = self.absolute();
        for part in absolute.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                part => parts.push(part),
            }
        }
        format!("/{}", parts.join("/"))
    }

    fn metadata(&self) -> Option<std::fs::Metadata> {
        std::fs::metadata(&self.path).ok()
    }

    /// The names in it, when it is a directory.
    fn names(&self) -> Option<Vec<String>> {
        let entries = std::fs::read_dir(&self.path).ok()?;
        Some(entries.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect())
    }
}

fn file_value(file: File) -> *mut Value {
    host_value(file)
}

fn boolean(b: bool) -> *mut Value {
    Value::boolean(b)
}

fn optional_string(s: Option<String>) -> *mut Value {
    s.map_or_else(Value::nil, |s| Value::string(&s))
}

impl HostObject for File {
    fn class(&self) -> &'static str {
        "File"
    }

    unsafe fn method(&self, _this: *mut Value, name: &str, args: &[*mut Value]) -> Option<*mut Value> {
        Some(match (name, args) {
            ("getPath" | "toString", []) => Value::string(&self.path),
            ("getName", []) => Value::string(self.name()),
            ("getParent", []) => optional_string(self.parent()),
            ("getParentFile", []) => self.parent().map_or_else(Value::nil, |p| file_value(File::new(&p))),
            ("getAbsolutePath", []) => Value::string(&self.absolute()),
            ("getAbsoluteFile", []) => file_value(File::new(&self.absolute())),
            ("getCanonicalPath", []) => Value::string(&self.canonical()),
            ("getCanonicalFile", []) => file_value(File::new(&self.canonical())),
            ("isAbsolute", []) => boolean(self.is_absolute()),
            ("exists", []) => boolean(self.metadata().is_some()),
            ("isDirectory", []) => boolean(self.metadata().is_some_and(|m| m.is_dir())),
            ("isFile", []) => boolean(self.metadata().is_some_and(|m| m.is_file())),
            ("isHidden", []) => boolean(self.name().starts_with('.')),
            ("canRead", []) => boolean(match self.metadata() {
                Some(m) if m.is_dir() => std::fs::read_dir(&self.path).is_ok(),
                Some(_) => std::fs::File::open(&self.path).is_ok(),
                None => false,
            }),
            ("canWrite", []) => boolean(self.metadata().is_some_and(|m| !m.permissions().readonly())),
            ("length", []) => Value::long(self.metadata().filter(|m| m.is_file()).map_or(0, |m| m.len() as i64)),
            ("lastModified", []) => Value::long(
                self.metadata()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_millis() as i64),
            ),
            // The names in a directory, or the files: nil when it is not one.
            ("list", []) => match self.names() {
                Some(names) => crate::array::object_array(names.iter().map(|n| Value::string(n)).collect(), "java.lang.String"),
                None => Value::nil(),
            },
            ("listFiles", []) => match self.names() {
                Some(names) => crate::array::object_array(
                    names.iter().map(|n| file_value(File::child(&self.path, n))).collect(),
                    "java.io.File",
                ),
                None => Value::nil(),
            },
            ("mkdir", []) => boolean(std::fs::create_dir(&self.path).is_ok()),
            ("mkdirs", []) => boolean(self.metadata().is_none() && std::fs::create_dir_all(&self.path).is_ok()),
            ("delete", []) => boolean(match self.metadata() {
                Some(m) if m.is_dir() => std::fs::remove_dir(&self.path).is_ok(),
                Some(_) => std::fs::remove_file(&self.path).is_ok(),
                None => false,
            }),
            // True when it made the file, false when it was there; an
            // IOException when it cannot be made.
            ("createNewFile", []) => {
                match std::fs::OpenOptions::new().write(true).create_new(true).open(&self.path) {
                    Ok(_) => boolean(true),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => boolean(false),
                    Err(e) => error::raise(Kind::Io, &reason(&e)),
                }
            }
            ("renameTo", [to]) => {
                let Some(to) = (unsafe { crate::host::downcast::<File>(*to) }) else {
                    return Some(error::expected_but(*to, "a file"));
                };
                boolean(std::fs::rename(&self.path, &to.path).is_ok())
            }
            ("setLastModified", [ms]) => {
                let ms = unsafe { int_arg(*ms) }?;
                let time = std::time::UNIX_EPOCH + std::time::Duration::from_millis(ms.max(0) as u64);
                boolean(std::fs::File::options().write(true).open(&self.path).and_then(|f| f.set_modified(time)).is_ok())
            }
            _ => return None,
        })
    }

    fn equals(&self, other: &dyn HostObject) -> bool {
        other.as_any().downcast_ref::<File>().is_some_and(|o| o.path == self.path)
    }

    /// Java's: its path's hash, mixed with 1234321.
    fn hash(&self) -> Option<i32> {
        Some(crate::hash::java_string_hash(&self.path) ^ 1234321)
    }

    fn text(&self) -> Option<String> {
        Some(self.path.clone())
    }

    fn compare(&self, other: &dyn HostObject) -> Option<Ordering> {
        other.as_any().downcast_ref::<File>().map(|o| self.path.cmp(&o.path))
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The error for opening what is not a file or a path, an illegal
/// argument as Clojure's.
fn not_a_file(x: *mut Value) -> *mut Value {
    error::raise(Kind::IllegalArgument, &format!("expected a file or a path, got {}", error::described(x)))
}

/// The path a file or a string names, borrowed.
unsafe fn path_of<'a>(val: *mut Value) -> Option<&'a str> {
    (unsafe { crate::host::downcast::<File>(val) }).map(|f| f.path.as_str()).or_else(|| unsafe { string_arg(val) })
}

/// `(clojure.java.io/as-file x)`'s work: the file a string names; a file
/// as is. Borrows `x`.
///
/// # Safety
///
/// `x` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_file(x: *mut Value) -> *mut Value {
    unsafe {
        if crate::host::downcast::<File>(x).is_some() {
            crate::value::clorus_retain(x);
            return x;
        }
        match string_arg(x) {
            Some(path) => file_value(File::new(path)),
            None => not_a_file(x),
        }
    }
}

/// The file `child` (a relative path) names in `parent` (a file or a
/// path), as Java's `new File(parent, child)`. Borrows its arguments.
///
/// # Safety
///
/// `parent` and `child` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_file_child(parent: *mut Value, child: *mut Value) -> *mut Value {
    unsafe {
        let Some(parent) = path_of(parent) else {
            return error::expected_but(parent, "a file or a path");
        };
        let Some(child) = string_arg(child) else {
            return error::expected_but(child, "a path");
        };
        file_value(File::child(parent, child))
    }
}

/// The path of `x`, a file or a string, as a string: what readers and
/// writers open. Borrows `x`.
///
/// # Safety
///
/// `x` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_file_path(x: *mut Value) -> *mut Value {
    unsafe {
        match path_of(x) {
            Some(path) => Value::string(path),
            None => not_a_file(x),
        }
    }
}

/// Whether `x` is a file.
///
/// # Safety
///
/// `x` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_file(x: *mut Value) -> *mut Value {
    unsafe { Value::boolean(crate::host::downcast::<File>(x).is_some()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_paths_as_java_does() {
        assert_eq!(File::new("a//b/").path, "a/b");
        assert_eq!(File::new("/").path, "/");
        assert_eq!(File::child("a", "b").path, "a/b");
        assert_eq!(File::child("", "b").path, "/b");
    }

    #[test]
    fn names_and_parents_as_java_does() {
        let f = File::new("/tmp/a/b.txt");
        assert_eq!((f.name(), f.parent().as_deref()), ("b.txt", Some("/tmp/a")));
        assert_eq!(File::new("/tmp").parent().as_deref(), Some("/"));
        assert_eq!(File::new("/").parent(), None);
        assert_eq!(File::new("b").parent(), None);
        assert_eq!(File::new("/a/./b/../c").canonical(), "/a/c");
    }

    #[test]
    fn hashes_as_java_does() {
        // (hash (java.io.File. "/tmp")) on the JVM.
        assert_eq!(File::new("/tmp").hash(), Some(crate::hash::java_string_hash("/tmp") ^ 1234321));
    }
}
