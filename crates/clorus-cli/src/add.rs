//! `clorus add` and `clorus remove`: a project's Rust dependencies, edited
//! as `cargo add` and `cargo remove` edit a `Cargo.toml`. Cargo does the
//! work: it reads the registry, picks the version, checks the features and
//! writes the dependency's spec. Clorus runs it on a scratch manifest
//! holding only that dependency, then copies the spec Cargo wrote into
//! `Clorus.toml`'s `[rust-dependencies]`, keeping the file's own comments,
//! order and formatting, and the dependency's `interface` key.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const MANIFEST: &str = "Clorus.toml";
const TABLE: &str = "rust-dependencies";

/// `clorus add ARGS`: `ARGS` as `cargo add` takes them (`uuid`,
/// `uuid@1.10`, `--features v4`, `--git URL`, `--path DIR`,
/// `--no-default-features`, `--rename NAME`...), for one crate.
pub fn add(args: &[String]) -> Result<(), String> {
    let project = std::env::current_dir().map_err(|e| format!("cannot read the current directory: {e}"))?;
    let target = clorus::toolchain::project_target_dir();
    let target = if target.is_absolute() { target } else { project.join(target) };
    add_in(&project, &target, args)
}

/// `clorus interface NAME`: write the Rust dependency `NAME`'s contract,
/// `interfaces/NAME.clri`, from what the program called of it when it last
/// ran, and name it in `Clorus.toml` (`interface = true`).
pub fn interface(name: &str) -> Result<(), String> {
    let project = std::env::current_dir().map_err(|e| format!("cannot read the current directory: {e}"))?;
    let manifest = crate::manifest::Manifest::from_file(&project.join(MANIFEST))?;
    if !manifest.rust_dependencies.contains_key(name) {
        return Err(format!("{name} is not a Rust dependency of this project; add it with `clorus add {name}`"));
    }
    let relative = Path::new("interfaces").join(format!("{name}.clri"));
    let file = project.join(&relative);
    if file.exists() {
        return Err(format!("{} exists: edit it, or remove it to write a new one", relative.display()));
    }
    let dependencies = manifest.rust_dependencies.iter().map(|(n, d)| (n.clone(), d.rebased(&project))).collect();
    let target = clorus::toolchain::project_target_dir();
    let target = if target.is_absolute() { target } else { project.join(target) };
    let source = crate::bridge::BridgeHost::new(dependencies, target, false).interface_source(name)?;
    fs::create_dir_all(project.join("interfaces")).map_err(|e| format!("cannot create interfaces/: {e}"))?;
    fs::write(&file, source).map_err(|e| format!("cannot write {}: {e}", relative.display()))?;
    // Named in the manifest: `interface = true` is interfaces/NAME.clri.
    let manifest_path = project.join(MANIFEST);
    let mut document = read_document(&manifest_path)?;
    let table = dependency_table_mut(&mut document);
    match table.get_mut(name) {
        Some(toml_edit::Item::Value(toml_edit::Value::InlineTable(spec))) => {
            spec.insert("interface", true.into());
            spec.fmt();
        }
        Some(toml_edit::Item::Table(spec)) => {
            spec.insert("interface", toml_edit::value(true));
        }
        Some(item) => {
            let version = item.as_str().unwrap_or_default().to_string();
            let mut spec = toml_edit::InlineTable::new();
            spec.insert("version", version.into());
            spec.insert("interface", true.into());
            spec.fmt();
            *item = toml_edit::Item::Value(toml_edit::Value::InlineTable(spec));
        }
        None => return Err(format!("{MANIFEST} has no Rust dependency `{name}`")),
    }
    write_document(&manifest_path, &document)?;
    crate::status::status("Wrote", format!("{}, the contract of {name}", relative.display()));
    Ok(())
}

/// `clorus remove NAME...`.
pub fn remove(names: &[String]) -> Result<(), String> {
    let project = std::env::current_dir().map_err(|e| format!("cannot read the current directory: {e}"))?;
    remove_in(&project, names)
}

fn add_in(project: &Path, target: &Path, args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Err("clorus add: name the crate to add, as `clorus add uuid --features v4`".into());
    }
    let manifest_path = project.join(MANIFEST);
    let mut document = read_document(&manifest_path)?;
    let scratch = scratch_dir(target)?;
    let scratch_manifest = scratch.join("Cargo.toml");
    // Every dependency the project has, so `cargo add` merges into the one
    // it names (adding features to it, keeping its source) as it would in
    // a Cargo.toml.
    let existing = dependency_table(&document).cloned().unwrap_or_default();
    let mut seed = toml_edit::DocumentMut::new();
    seed["package"]["name"] = toml_edit::value("clorus-add");
    seed["package"]["version"] = toml_edit::value("0.0.0");
    seed["package"]["edition"] = toml_edit::value("2021");
    seed["workspace"] = toml_edit::table();
    let mut seeded = toml_edit::Table::new();
    for (name, item) in existing.iter() {
        seeded.insert(name, cargo_item(item, project, &scratch));
    }
    seed["dependencies"] = toml_edit::Item::Table(seeded.clone());
    fs::create_dir_all(scratch.join("src")).map_err(|e| format!("cannot create {}: {e}", scratch.display()))?;
    fs::write(scratch.join("src/lib.rs"), "").map_err(|e| format!("cannot write the scratch crate: {e}"))?;
    fs::write(&scratch_manifest, seed.to_string()).map_err(|e| format!("cannot write {}: {e}", scratch_manifest.display()))?;

    let output = Command::new("cargo")
        .arg("add")
        .args(args)
        .arg("--manifest-path")
        .arg(&scratch_manifest)
        // `--path` is read from the project, as `cargo add` reads it from
        // where it runs.
        .current_dir(project)
        .output()
        .map_err(|e| crate::bridge::cannot_run("cargo", &e))?;
    let report = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        return Err(cargo_failure("add", &report));
    }

    let added = read_document(&scratch_manifest)?;
    let after = added.get("dependencies").and_then(|d| d.as_table()).cloned().unwrap_or_default();
    let mut changed = Vec::new();
    for (name, item) in after.iter() {
        let before = seeded.get(name).map(|i| i.to_string());
        if before.as_deref() != Some(&item.to_string()) {
            changed.push((name.to_string(), item.clone()));
        }
    }
    if changed.is_empty() {
        crate::status::note(format!("{MANIFEST} already has {}", args[0]));
        return Ok(());
    }
    let table = dependency_table_mut(&mut document);
    for (name, item) in changed {
        let mut item = project_item(&item, &scratch, project);
        // Clorus's own key survives a re-add, as Cargo keeps keys it does
        // not know.
        if let Some(interface) = existing.get(&name).and_then(|old| old.get("interface")).cloned() {
            if let Some(inline) = item.as_inline_table_mut() {
                inline.insert("interface", interface.into_value().expect("interface is a value"));
            } else if let Some(version) = item.as_str().map(str::to_string) {
                let mut inline = toml_edit::InlineTable::new();
                inline.insert("version", version.into());
                inline.insert("interface", interface.into_value().expect("interface is a value"));
                item = toml_edit::value(inline);
            }
        }
        let verb = if existing.contains_key(&name) { "Updating" } else { "Adding" };
        crate::status::status(verb, format!("{name} = {} in [{TABLE}]", item.to_string().trim()));
        table.insert(&name, item);
    }
    write_document(&manifest_path, &document)
}

fn remove_in(project: &Path, names: &[String]) -> Result<(), String> {
    if names.is_empty() {
        return Err("clorus remove: name the crate to remove".into());
    }
    let manifest_path = project.join(MANIFEST);
    let mut document = read_document(&manifest_path)?;
    let Some(table) = document.get_mut(TABLE).and_then(|t| t.as_table_like_mut()) else {
        return Err(format!("{MANIFEST} has no [{TABLE}]"));
    };
    for name in names {
        if table.remove(name).is_none() {
            return Err(format!("{MANIFEST} has no Rust dependency `{name}`"));
        }
        crate::status::status("Removing", format!("{name} from [{TABLE}]"));
    }
    write_document(&manifest_path, &document)
}

fn read_document(path: &Path) -> Result<toml_edit::DocumentMut, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    text.parse().map_err(|e| format!("cannot parse {}: {e}", path.display()))
}

fn write_document(path: &Path, document: &toml_edit::DocumentMut) -> Result<(), String> {
    let text = document.to_string();
    // Check before writing: a manifest Clorus cannot read again is never
    // left behind.
    toml::from_str::<crate::manifest::Manifest>(&text).map_err(|e| format!("the edited {MANIFEST} does not parse: {e}"))?;
    fs::write(path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

fn dependency_table(document: &toml_edit::DocumentMut) -> Option<&toml_edit::Table> {
    document.get(TABLE).and_then(|t| t.as_table())
}

fn dependency_table_mut(document: &mut toml_edit::DocumentMut) -> &mut toml_edit::Table {
    if !document.contains_key(TABLE) {
        document[TABLE] = toml_edit::table();
    }
    document[TABLE].as_table_mut().expect("[rust-dependencies] is a table")
}

/// Where `cargo add` runs: under the project's target directory, so it
/// never joins a Cargo workspace the project sits in.
fn scratch_dir(target: &Path) -> Result<PathBuf, String> {
    let dir = target.join("clorus-add");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    Ok(dir)
}

/// A project dependency as Cargo reads it from the scratch crate: without
/// `interface`, its path taken from the scratch directory.
fn cargo_item(item: &toml_edit::Item, project: &Path, scratch: &Path) -> toml_edit::Item {
    let mut item = item.clone();
    if let Some(table) = item.as_table_like_mut() {
        table.remove("interface");
        if let Some(path) = table.get_mut("path") {
            if let Some(p) = path.as_str() {
                *path = toml_edit::value(relative(&project.join(p), scratch));
            }
        }
    }
    item
}

/// A spec Cargo wrote in the scratch crate, its path taken from the project.
fn project_item(item: &toml_edit::Item, scratch: &Path, project: &Path) -> toml_edit::Item {
    let mut item = item.clone();
    if let Some(table) = item.as_table_like_mut() {
        if let Some(path) = table.get_mut("path") {
            if let Some(p) = path.as_str() {
                *path = toml_edit::value(relative(&scratch.join(p), project));
            }
        }
    }
    item
}

/// `path` relative to `base`, both absolute, with `/` separators.
fn relative(path: &Path, base: &Path) -> String {
    let path = normalize(path);
    let base = normalize(base);
    let common = path.components().zip(base.components()).take_while(|(a, b)| a == b).count();
    let mut out = PathBuf::new();
    for _ in base.components().skip(common) {
        out.push("..");
    }
    for part in path.components().skip(common) {
        out.push(part);
    }
    let text = out.to_string_lossy().replace('\\', "/");
    if text.is_empty() { ".".into() } else { text }
}

/// `path` with `.` and `..` resolved, without touching the file system.
fn normalize(path: &Path) -> PathBuf {
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// Cargo's error, from its first `error:` line on: its progress lines
/// before it ("Updating", "Adding") and any line naming the scratch crate
/// are not the user's.
fn cargo_failure(command: &str, report: &str) -> String {
    let lines: Vec<&str> = report.lines().collect();
    let start = lines.iter().position(|line| line.starts_with("error")).unwrap_or(0);
    let kept: Vec<&str> = lines[start..].iter().copied().filter(|line| !line.contains("clorus-add")).collect();
    let text = kept.join("\n");
    format!("clorus {command}: {}", text.trim().trim_start_matches("error: "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(manifest: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(MANIFEST), manifest).unwrap();
        dir
    }

    fn local_crate(dir: &Path, name: &str) {
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("Cargo.toml"), format!("[package]\nname = \"{name}\"\nversion = \"0.3.0\"\nedition = \"2021\"\n\n[features]\nfast = []\n")).unwrap();
        fs::write(dir.join("src/lib.rs"), "").unwrap();
    }

    const BASE: &str = "# my app\n[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[build]\nsrc = [\"src\"] # sources\n";

    #[test]
    fn adds_a_path_crate_keeping_the_file_and_relative_paths() {
        let dir = project(BASE);
        local_crate(&dir.path().join("native/mathlib"), "mathlib");
        add_in(dir.path(), &dir.path().join("target"), &["mathlib".into(), "--path".into(), "native/mathlib".into(), "--features".into(), "fast".into(), "--offline".into()]).unwrap();
        let text = fs::read_to_string(dir.path().join(MANIFEST)).unwrap();
        assert!(text.starts_with("# my app\n"), "{text}");
        assert!(text.contains("src = [\"src\"] # sources"), "{text}");
        let manifest: crate::manifest::Manifest = toml::from_str(&text).unwrap();
        let dep = &manifest.rust_dependencies["mathlib"];
        assert_eq!(dep.get_path(), Some("native/mathlib"), "{text}");
        let spec = dep.cargo_spec();
        assert_eq!(spec["features"].as_array().unwrap()[0].as_str(), Some("fast"), "{text}");
    }

    #[test]
    fn re_adding_keeps_the_interface_key_and_remove_drops_the_crate() {
        let dir = project(&format!("{BASE}\n[rust-dependencies]\nmathlib = {{ path = \"native/mathlib\", interface = \"m.clri\" }}\n"));
        local_crate(&dir.path().join("native/mathlib"), "mathlib");
        add_in(dir.path(), &dir.path().join("target"), &["mathlib".into(), "--path".into(), "native/mathlib".into(), "--features".into(), "fast".into(), "--offline".into()]).unwrap();
        let text = fs::read_to_string(dir.path().join(MANIFEST)).unwrap();
        let manifest: crate::manifest::Manifest = toml::from_str(&text).unwrap();
        assert!(matches!(
            manifest.rust_dependencies["mathlib"].get_interface(),
            Some(crate::manifest::InterfaceSpec::Path(ref p)) if p == "m.clri"
        ), "{text}");
        remove_in(dir.path(), &["mathlib".into()]).unwrap();
        let text = fs::read_to_string(dir.path().join(MANIFEST)).unwrap();
        let manifest: crate::manifest::Manifest = toml::from_str(&text).unwrap();
        assert!(manifest.rust_dependencies.is_empty(), "{text}");
        assert!(remove_in(dir.path(), &["mathlib".into()]).unwrap_err().contains("no Rust dependency"));
    }

    #[test]
    fn a_feature_the_crate_lacks_is_cargos_error_and_leaves_the_manifest() {
        let dir = project(BASE);
        local_crate(&dir.path().join("native/mathlib"), "mathlib");
        let error = add_in(dir.path(), &dir.path().join("target"), &["mathlib".into(), "--path".into(), "native/mathlib".into(), "--features".into(), "nope".into(), "--offline".into()]).unwrap_err();
        assert!(error.contains("nope"), "{error}");
        assert_eq!(fs::read_to_string(dir.path().join(MANIFEST)).unwrap(), BASE);
    }

    #[test]
    fn relative_paths_climb_and_descend() {
        assert_eq!(relative(Path::new("/a/b/c"), Path::new("/a/x")), "../b/c");
        assert_eq!(relative(Path::new("/a/b"), Path::new("/a/b")), ".");
        assert_eq!(relative(Path::new("/a/b/../c"), Path::new("/a")), "c");
    }
}
