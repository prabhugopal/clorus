//! `.clip` packages: a Clorus library as source, as a Clojure library is
//! a jar of its source and a Rust crate a `.crate` of its source. A
//! `.clip` is a ZIP archive of the library's `Clorus.toml`, its source
//! directories, its README and license, and the Rust crates it depends on
//! by path inside it. The program that depends on it unpacks it and
//! compiles it with its own compiler (see `deps`), so a package works with
//! any Clorus and carries no copy of `clojure.core`.

use crate::status::{note, status};
use crate::manifest::Manifest;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Package the library in the current directory as `output` (by default
/// `<name>-<version>.clip`), after checking that it compiles.
pub fn pack(output: Option<String>) -> Result<(), String> {
    let manifest = Manifest::load("Clorus.toml").map_err(|e| format!("Failed to load Clorus.toml: {e}"))?;
    let output = output.unwrap_or_else(|| format!("{}-{}.clip", manifest.package.name, manifest.package.version));
    status("Packaging", format!("{} v{} as {output}", manifest.package.name, manifest.package.version));

    // A package that does not compile is no use to anyone.
    crate::commands::check()?;

    let root = std::env::current_dir().map_err(|e| format!("cannot read the current directory: {e}"))?;
    let mut contents: Vec<PathBuf> = vec![PathBuf::from("Clorus.toml")];
    for dir in manifest.source_dirs() {
        if !root.join(&dir).is_dir() {
            return Err(format!("source directory {dir} does not exist"));
        }
        contents.push(PathBuf::from(dir));
    }
    for entry in fs::read_dir(&root).map_err(|e| format!("cannot read {}: {e}", root.display()))?.flatten() {
        let name = entry.file_name().to_string_lossy().to_uppercase();
        if entry.path().is_file() && (name.starts_with("README") || name.starts_with("LICENSE")) {
            contents.push(PathBuf::from(entry.file_name()));
        }
    }
    // A Rust crate it depends on by path travels with it, so must be inside it.
    let mut names: Vec<_> = manifest.rust_dependencies.keys().cloned().collect();
    names.sort();
    for name in names {
        let Some(path) = manifest.rust_dependencies[&name].get_path() else { continue };
        let inside = root
            .join(path)
            .canonicalize()
            .ok()
            .and_then(|crate_dir| crate_dir.strip_prefix(root.canonicalize().ok()?).ok().map(Path::to_path_buf));
        match inside {
            Some(relative) if !relative.as_os_str().is_empty() => contents.push(relative),
            Some(_) => {}
            None => {
                return Err(format!(
                    "Rust dependency {name} ({path}) is outside the package, so the package cannot carry it: \
                     move it inside, or depend on it by version"
                ))
            }
        }
    }

    let file = File::create(&output).map_err(|e| format!("cannot create {output}: {e}"))?;
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let mut files = 0;
    for item in &contents {
        add(&mut zip, &root, &root.join(item), &options, &mut files)?;
    }
    zip.finish().map_err(|e| format!("cannot write {output}: {e}"))?;
    status("Packaged", format!("{output} ({files} files)"));
    note("");
    note("Depend on it from another project's Clorus.toml:");
    note("    [dependencies]");
    note(format!("    {} = {{ path = \"{output}\" }}", manifest.package.name));
    Ok(())
}

/// Add `path` (a file, or a directory and what it holds, but no build
/// output or hidden files) to `zip`, named relative to `root`.
fn add<W: Write + std::io::Seek>(
    zip: &mut zip::ZipWriter<W>,
    root: &Path,
    path: &Path,
    options: &zip::write::FileOptions,
    files: &mut usize,
) -> Result<(), String> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if name.starts_with('.') || (path.is_dir() && name == "target") {
        return Ok(());
    }
    let relative = path.strip_prefix(root).map_err(|e| format!("{}: {e}", path.display()))?;
    let entry = relative.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
    if path.is_dir() {
        let mut children: Vec<_> = fs::read_dir(path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?
            .flatten()
            .map(|entry| entry.path())
            .collect();
        children.sort();
        for child in children {
            add(zip, root, &child, options, files)?;
        }
    } else {
        let mut bytes = Vec::new();
        File::open(path)
            .and_then(|mut file| file.read_to_end(&mut bytes))
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        zip.start_file(entry, *options).map_err(|e| format!("cannot add {}: {e}", path.display()))?;
        zip.write_all(&bytes).map_err(|e| format!("cannot add {}: {e}", path.display()))?;
        *files += 1;
    }
    Ok(())
}

/// Unpack the package `clip` under the project's target directory, unless
/// it is unpacked there already, and return the directory.
pub fn unpack(clip: &Path) -> Result<PathBuf, String> {
    let dir = crate::deps::unpack_dir(clip);
    if crate::deps::is_current(&dir, clip) {
        return Ok(dir);
    }
    let file = File::open(clip).map_err(|e| format!("cannot open {}: {e}", clip.display()))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("{} is not a .clip package: {e}", clip.display()))?;
    if archive.by_name("Clorus.toml").is_err() {
        return Err(format!(
            "{} holds code compiled by an older Clorus, not source: packages are source now, \
             compiled by the program that uses them; rebuild it with `clorus pack` in its project",
            clip.display()
        ));
    }
    if dir.exists() {
        fs::remove_dir_all(&dir).map_err(|e| format!("cannot clear {}: {e}", dir.display()))?;
    }
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(|e| format!("{}: {e}", clip.display()))?;
        let Some(relative) = entry.enclosed_name().map(Path::to_path_buf) else {
            return Err(format!("{}: entry {} leaves the package", clip.display(), entry.name()));
        };
        let out = dir.join(relative);
        if entry.is_dir() {
            fs::create_dir_all(&out).map_err(|e| format!("cannot create {}: {e}", out.display()))?;
            continue;
        }
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        let mut file = File::create(&out).map_err(|e| format!("cannot create {}: {e}", out.display()))?;
        std::io::copy(&mut entry, &mut file).map_err(|e| format!("cannot unpack {}: {e}", out.display()))?;
    }
    Ok(dir)
}

/// Install a .clip package: copy it into `libs/` (with `local`) or
/// `~/.clorus/packages`, for a project to depend on by path.
pub fn install(clip_path: &str, local: bool) -> Result<(), String> {
    let clip_path = Path::new(clip_path);
    if !clip_path.is_file() {
        return Err(format!("File not found: {}", clip_path.display()));
    }
    let install_dir = if local {
        PathBuf::from("libs")
    } else {
        let home = std::env::var("HOME").map_err(|_| "HOME environment variable not set".to_string())?;
        PathBuf::from(home).join(".clorus").join("packages")
    };
    fs::create_dir_all(&install_dir).map_err(|e| format!("cannot create {}: {e}", install_dir.display()))?;
    let filename = clip_path.file_name().ok_or_else(|| "Invalid filename".to_string())?;
    let dest_path = install_dir.join(filename);
    fs::copy(clip_path, &dest_path).map_err(|e| format!("cannot copy to {}: {e}", dest_path.display()))?;
    status("Installed", dest_path.display());
    note("");
    note("Depend on it from a project's Clorus.toml:");
    note("    [dependencies]");
    note(format!("    package-name = {{ path = \"{}\" }}", dest_path.display()));
    Ok(())
}
