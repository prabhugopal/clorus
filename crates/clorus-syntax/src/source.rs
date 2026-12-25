//! Clorus source files. `.clrs` is the extension Clorus's files have;
//! `.clr` is read too.

use std::path::Path;

/// The extension of a Clorus source file.
pub const EXTENSION: &str = "clrs";

/// Every extension a source file is read with, the standard one first:
/// when a namespace has a file of each, the `.clrs` one is it.
pub const EXTENSIONS: &[&str] = &[EXTENSION, "clr"];

/// Whether `path` is a Clorus source file, by its extension.
pub fn is_source(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| EXTENSIONS.contains(&e))
}
