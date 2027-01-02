//! `clorus cache`: what Clorus's cache holds, and trimming it now.
//!
//! Each part of the cache keeps itself to a limit as it is used (see
//! `clorus::toolchain::cache_areas` and `clorus_bridge::rust_build_area`).
//! `stats` reports each part and its limit; `prune` removes now what
//! those limits would remove the next time the part is used, and nothing
//! else, so a build running meanwhile keeps what it is using.

use clorus::toolchain::{size, CacheArea};

/// Every part of the cache, or an error when there is no cache directory.
fn areas() -> Result<(std::path::PathBuf, Vec<CacheArea>), String> {
    let cache = clorus::toolchain::cache_dir().ok_or("there is no cache directory: set CLORUS_CACHE_DIR or HOME")?;
    let mut areas = clorus::toolchain::cache_areas(&cache);
    areas.push(clorus_bridge::rust_build_area(&cache));
    Ok((cache, areas))
}

/// `clorus cache stats`.
pub fn stats() -> Result<(), String> {
    let (cache, areas) = areas()?;
    let total: u64 = areas.iter().map(|a| a.bytes).sum();
    println!("Cache: {} ({})", cache.display(), size(total));
    println!();
    for area in &areas {
        println!("{:<11} {:>9}  {:>5} {:<12} {}", area.name, size(area.bytes), area.entries, area.entry_kind, area.policy);
        for part in &area.parts {
            println!("    {part}");
        }
    }
    let stale: u64 = areas.iter().flat_map(|a| &a.stale).map(|(_, bytes)| bytes).sum();
    println!();
    if stale == 0 {
        println!("Every part is within its limit: `clorus cache prune` would remove nothing.");
    } else {
        println!("Past their limits now: {}. `clorus cache prune --dry-run` lists it.", size(stale));
    }
    Ok(())
}

/// `clorus cache prune`, or with `dry_run`, what it would remove.
pub fn prune(dry_run: bool) -> Result<(), String> {
    let (_, areas) = areas()?;
    let mut removed = 0;
    let mut failed = Vec::new();
    for area in areas.iter().filter(|a| !a.stale.is_empty()) {
        let bytes: u64 = area.stale.iter().map(|(_, b)| b).sum();
        let what = match area.parts.is_empty() {
            true => format!("{} of {} {}, least recently used", area.stale.len(), area.entries, area.entry_kind),
            false => area.stale.iter().map(|(path, _)| path.display().to_string()).collect::<Vec<_>>().join(", "),
        };
        println!("{:<11} {:>9}  {what}", area.name, size(bytes));
        if let Some(note) = &area.stale_note {
            println!("    {note}");
        }
        if dry_run {
            continue;
        }
        for (path, bytes) in &area.stale {
            let result = if path.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) };
            match result {
                Ok(()) => removed += bytes,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => failed.push(format!("{}: {e}", path.display())),
            }
        }
    }
    let stale: u64 = areas.iter().flat_map(|a| &a.stale).map(|(_, bytes)| bytes).sum();
    match (stale, dry_run) {
        (0, _) => println!("Every part is within its limit: nothing to remove."),
        (_, true) => println!("Would remove {}. Run `clorus cache prune` to remove it.", size(stale)),
        (_, false) => println!("Removed {}.", size(removed)),
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(format!("could not remove:\n  {}", failed.join("\n  ")))
    }
}
