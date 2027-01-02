//! `clorus cache`: it reports each part of the cache and removes what
//! that part's own limit would, and nothing else.

use std::fs;
use std::process::Command;
use std::time::{Duration, SystemTime};

fn clorus(cache: &std::path::Path, args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_clorus")).args(args).env("CLORUS_CACHE_DIR", cache).output().unwrap();
    (out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr))
}

/// A file of `len` bytes (sparse: it takes no disk), last used `ago`.
fn entry(path: &std::path::Path, len: u64, ago: Duration) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let file = fs::File::create(path).unwrap();
    file.set_len(len).unwrap();
    file.set_modified(SystemTime::now() - ago).unwrap();
}

#[test]
fn prune_removes_what_each_limit_would_and_a_dry_run_nothing() {
    let cache = tempfile::tempdir().unwrap();
    let c = cache.path();
    let hour = Duration::from_secs(3600);
    // AOT objects past their 1 GiB limit: the oldest go, to 512 MiB.
    entry(&c.join("aot/old.o"), 700 << 20, 3 * hour);
    entry(&c.join("aot/new.o"), 400 << 20, hour);
    // Within their limit: kept.
    entry(&c.join("objects/a.o"), 1 << 20, 5 * hour);
    entry(&c.join("stdlib-aaaa-bbbb.bin"), 1 << 20, 5 * hour);
    // An older Rust build generation unused for two days, and the newest.
    entry(&c.join("rust-build/0/release/dep.rlib"), 10 << 20, Duration::ZERO);
    entry(&c.join("rust-build/0/used"), 0, 48 * hour);
    entry(&c.join("rust-build/1/used"), 0, 48 * hour);

    let (ok, stats) = clorus(c, &["cache", "stats"]);
    assert!(ok, "{stats}");
    for line in ["aot", "1.1 GiB", "2 objects", "generation 0", "generation 1", "(newest, in use)", "Past their limits now: 710 MiB"] {
        assert!(stats.contains(line), "no {line:?} in:\n{stats}");
    }

    let (ok, dry) = clorus(c, &["cache", "prune", "--dry-run"]);
    assert!(ok, "{dry}");
    assert!(dry.contains("Would remove 710 MiB"), "{dry}");
    assert!(dry.contains("1 of 2 objects"), "{dry}");
    assert!(c.join("aot/old.o").exists() && c.join("rust-build/0").exists(), "a dry run removed something");

    let (ok, pruned) = clorus(c, &["cache", "prune"]);
    assert!(ok, "{pruned}");
    assert!(pruned.contains("Removed 710 MiB"), "{pruned}");
    assert!(!c.join("aot/old.o").exists() && !c.join("rust-build/0").exists());
    for kept in ["aot/new.o", "objects/a.o", "stdlib-aaaa-bbbb.bin", "rust-build/1/used"] {
        assert!(c.join(kept).exists(), "{kept} was removed");
    }

    let (ok, again) = clorus(c, &["cache", "prune"]);
    assert!(ok && again.contains("nothing to remove"), "{again}");
}
