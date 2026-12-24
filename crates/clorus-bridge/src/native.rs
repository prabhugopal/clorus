//! The native libraries a Rust static library needs when an executable
//! links it, as `rustc` says them (`--print native-static-libs`): the
//! standard library's (`-lm` and `-ldl` on Linux, `-lSystem` on macOS) and
//! any a crate links to (`-lssl`, `-framework IOSurface`). Linking without
//! them leaves their symbols undefined, on one platform and not another.

use std::path::{Path, PathBuf};
use std::process::Command;

/// What `rustc` prints before the list.
const NOTE: &str = "native-static-libs:";

/// A static library and the native libraries to link after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaticLibrary {
    pub path: PathBuf,
    /// Linker arguments, in `rustc`'s order (`-lm`, `-framework`, `Foo`).
    pub native: Vec<String>,
}

/// The list in `rustc`'s output (plain, or Cargo's JSON messages), as
/// linker arguments; empty when it says none.
pub fn parse(output: &str) -> Vec<String> {
    let Some(at) = output.find(NOTE) else { return Vec::new() };
    let rest = &output[at + NOTE.len()..];
    // To the end of the note: its line, or its JSON string.
    let end = rest.find(['\n', '"', '\\']).unwrap_or(rest.len());
    rest[..end].split_whitespace().map(str::to_string).collect()
}

/// What Rust's standard library needs linked on this platform: what
/// `rustc` says of an empty static library, built in `dir`.
pub fn standard_libraries(dir: &Path) -> Result<Vec<String>, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let source = dir.join("empty.rs");
    std::fs::write(&source, "").map_err(|e| format!("cannot write {}: {e}", source.display()))?;
    let output = Command::new("rustc")
        .args(["--crate-type", "staticlib", "--crate-name", "clorus_native_probe", "--print", "native-static-libs", "-o"])
        .arg(dir.join("libclorus_native_probe.a"))
        .arg(&source)
        .output()
        .map_err(|e| crate::cannot_run("rustc", &e))?;
    if !output.status.success() {
        return Err(format!("rustc --print native-static-libs failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    Ok(parse(&String::from_utf8_lossy(&output.stderr)))
}

/// Libraries the system C compiler driver (`cc`) links every program with:
/// macOS's links libSystem, and its linker warns when it is named again.
const DRIVER_LINKS: &[&str] = if cfg!(target_os = "macos") { &["-lSystem"] } else { &[] };

/// `libraries` as arguments to `cc`: without those it links anyway, and
/// each library once (at its first place; a `-framework` keeps its name).
pub fn for_driver(libraries: &[String]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    let mut args = libraries.iter();
    while let Some(arg) = args.next() {
        let item = match arg.as_str() {
            "-framework" => match args.next() {
                Some(name) => vec![arg.clone(), name.clone()],
                None => break,
            },
            _ => vec![arg.clone()],
        };
        if !DRIVER_LINKS.contains(&item[0].as_str()) && seen.insert(item.join(" ")) {
            out.extend(item);
        }
    }
    out
}

/// The file beside a kept static library holding its native libraries.
pub(crate) fn list_file(library: &Path) -> PathBuf {
    library.with_extension("native")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_is_read_from_plain_output_and_from_cargos_json() {
        let plain = "note: Link against the following native artifacts...\n\nnote: native-static-libs: -lgcc_s -lutil -lm -lc\n";
        assert_eq!(parse(plain), ["-lgcc_s", "-lutil", "-lm", "-lc"]);
        let json = r#"{"reason":"compiler-message","message":{"rendered":"note: native-static-libs: -framework IOSurface -lSystem -lc -lm\n\n","level":"note"}}"#;
        assert_eq!(parse(json), ["-framework", "IOSurface", "-lSystem", "-lc", "-lm"]);
        assert!(parse("Finished release").is_empty());
    }

    #[test]
    fn the_driver_is_given_each_library_once_and_not_its_own() {
        let list: Vec<String> =
            ["-framework", "IOSurface", "-lm", "-lSystem", "-framework", "IOSurface", "-lm", "-lc"].map(String::from).into();
        let expected: &[&str] = if cfg!(target_os = "macos") {
            &["-framework", "IOSurface", "-lm", "-lc"]
        } else {
            &["-framework", "IOSurface", "-lm", "-lSystem", "-lc"]
        };
        assert_eq!(for_driver(&list), expected);
    }

    #[test]
    fn the_standard_library_needs_its_platforms_libraries() {
        let dir = std::env::temp_dir().join(format!("clorus-native-{}", std::process::id()));
        let libraries = standard_libraries(&dir).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        // The math library: macOS's is in libSystem, Linux's is libm.
        let expected = if cfg!(target_os = "macos") { "-lSystem" } else { "-lm" };
        assert!(libraries.iter().any(|l| l == expected), "{libraries:?}");
    }
}
