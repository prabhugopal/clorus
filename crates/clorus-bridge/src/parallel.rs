//! Checking a batch of probes on several cores. `rustc` type-checks a
//! crate on one thread, and a probe it rejects is the slow part (what it
//! says of a method a type lacks is looked for in every crate's traits),
//! so a large batch is split into parts checked at once: copies of the
//! bridge crate, each with its share of the probes and the others' lines
//! left blank, so what `rustc` says of each is at the line, in the file
//! (`src/lib.rs`), it has in the whole. Cargo still runs the check, the
//! dependencies as it builds them: it runs `rustc` for the bridge crate
//! through the host's executable (`RUSTC_WORKSPACE_WRAPPER`), which checks
//! the parts (`as_rustc_wrapper`) and says what they said, once each.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// Where the parts of a check are (one directory each, as `0`, `1`, ...),
/// for the wrapper: set only for the `cargo check` that has them.
const PARTS_ENV: &str = "CLORUS_PROBE_PARTS";

/// The directory, in the bridge crate's, the parts are written to.
const PARTS_DIR: &str = "probe-parts";

/// The most parts a batch is checked in (`CLORUS_PROBE_JOBS` overrides it;
/// 1 checks every batch whole): each is a `rustc` holding the dependencies'
/// metadata, some hundreds of megabytes for a large crate.
const MOST_PARTS: usize = 4;

/// The fewest probes a part is given: each part costs a `rustc`'s start
/// (reading the dependencies), which a few probes do not repay.
const FEWEST_PER_PART: usize = 32;

/// What a wrapper says when a part's `rustc` was killed by a signal, as
/// Cargo says it of a `rustc` it ran (see `building::killed`).
pub(crate) const KILLED: &str = "clorus: rustc was killed by a signal";

/// The host's executable, which Cargo runs `rustc` through to check the
/// parts (see `check_in_parallel_with`).
static WRAPPER: OnceLock<PathBuf> = OnceLock::new();

/// Let a probe check be split into parts checked at once, by Cargo running
/// `rustc` through `executable`: the host's own, which calls
/// [`as_rustc_wrapper`] first thing. Without it, batches are checked whole.
pub fn check_in_parallel_with(executable: PathBuf) {
    let _ = WRAPPER.set(executable);
}

/// How many parts `probes` probes are checked in.
fn parts_for(probes: usize) -> usize {
    if WRAPPER.get().is_none() || std::env::var_os("RUSTC_WORKSPACE_WRAPPER").is_some_and(|w| !w.is_empty()) {
        return 1;
    }
    let most = std::env::var("CLORUS_PROBE_JOBS").ok().and_then(|n| n.parse().ok()).filter(|n: &usize| *n > 0).unwrap_or_else(|| {
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        MOST_PARTS.min(cores.div_ceil(2)).max(1)
    });
    (probes / FEWEST_PER_PART).clamp(1, most)
}

/// Write the parts of a check of `lib_rs` in the bridge crate at `dir`,
/// when its `probes` (among the adapters at `lines`) are enough for more
/// than one: the environment Cargo is run with for them, else none (and
/// no parts left from an earlier check).
pub(crate) fn write_parts(dir: &Path, lib_rs: &str, lines: &[(usize, usize, String)], probes: &[&String]) -> Result<Vec<(&'static str, OsString)>, String> {
    let root = dir.join(PARTS_DIR);
    if root.exists() {
        fs::remove_dir_all(&root).map_err(|e| format!("cannot remove {}: {e}", root.display()))?;
    }
    let parts = parts_for(probes.len());
    let Some(wrapper) = WRAPPER.get().filter(|_| parts > 1) else { return Ok(Vec::new()) };
    for (part, source) in split(lib_rs, lines, probes, parts).into_iter().enumerate() {
        let src = root.join(part.to_string()).join("src");
        fs::create_dir_all(&src).map_err(|e| format!("cannot create {}: {e}", src.display()))?;
        fs::write(src.join("lib.rs"), source).map_err(|e| format!("cannot write {}: {e}", src.display()))?;
    }
    Ok(vec![("RUSTC_WORKSPACE_WRAPPER", wrapper.clone().into_os_string()), (PARTS_ENV, root.into_os_string())])
}

/// Remove the parts of the last check of the bridge crate at `dir`.
pub(crate) fn remove_parts(dir: &Path) {
    let _ = fs::remove_dir_all(dir.join(PARTS_DIR));
}

/// `lib_rs` as `parts` parts: each with every adapter but the `probes`
/// (at `lines`) dealt to the others, whose lines are spaces, as long as
/// they were: what `rustc` says is at the line, column and byte it has in
/// the whole.
fn split(lib_rs: &str, lines: &[(usize, usize, String)], probes: &[&String], parts: usize) -> Vec<String> {
    let part_of: std::collections::HashMap<&str, usize> = probes.iter().enumerate().map(|(i, name)| (name.as_str(), i % parts)).collect();
    let source: Vec<&str> = lib_rs.split_inclusive('\n').collect();
    (0..parts)
        .map(|part| {
            let mut kept: Vec<std::borrow::Cow<str>> = source.iter().map(|line| std::borrow::Cow::Borrowed(*line)).collect();
            for (first, last, name) in lines {
                if part_of.get(name.as_str()).is_some_and(|p| *p != part) {
                    for line in &mut kept[first - 1..*last] {
                        let text = line.strip_suffix('\n').unwrap_or(line);
                        let blank = " ".repeat(text.len()) + &line[text.len()..];
                        *line = std::borrow::Cow::Owned(blank);
                    }
                }
            }
            kept.concat()
        })
        .collect()
}

/// When Cargo ran this process as the `rustc` wrapper of a check with
/// parts (see `write_parts`): run `rustc` as asked, the bridge crate's as
/// its parts, and the exit code to end with. None for any other start.
/// A host that lets checks be split calls it before anything else.
pub fn as_rustc_wrapper() -> Option<i32> {
    let parts = PathBuf::from(std::env::var_os(PARTS_ENV)?);
    let mut args = std::env::args_os().skip(1);
    let rustc = args.next()?;
    let args: Vec<OsString> = args.collect();
    let bridge = args.windows(2).any(|pair| pair[0] == "--crate-name" && pair[1] == crate::CRATE);
    // An argument file would hold the output directory out of reach.
    let by_file = args.iter().any(|a| a.to_string_lossy().starts_with('@'));
    if !bridge || by_file || !parts.join("0").is_dir() {
        return Some(passed_on(Command::new(&rustc).args(&args)));
    }
    Some(in_parts(&rustc, &args, &parts))
}

/// `rustc` run as Cargo asked: its exit code, or `KILLED` said if a signal
/// ended it.
fn passed_on(command: &mut Command) -> i32 {
    match command.status() {
        Ok(status) => status.code().unwrap_or_else(|| {
            eprintln!("{KILLED}");
            1
        }),
        Err(e) => {
            eprintln!("clorus: cannot run rustc: {e}");
            1
        }
    }
}

/// Check the bridge crate as its parts in `root`, at once: what they said,
/// each thing once, and 1 if any rejected anything. When none did, the
/// whole is checked as Cargo asked, for the output Cargo expects.
fn in_parts(rustc: &OsString, args: &[OsString], root: &Path) -> i32 {
    let mut parts: Vec<PathBuf> = fs::read_dir(root).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.join("src/lib.rs").is_file()).collect();
    parts.sort_by_key(|p| p.file_name().and_then(|n| n.to_str()).and_then(|n| n.parse::<usize>().ok()));
    let mut running = Vec::new();
    for part in &parts {
        let said = part.join("said");
        let Ok(file) = fs::File::create(&said) else { return passed_on(Command::new(rustc).args(args)) };
        // Its own output directory, so no two write one file.
        let mut own = args.to_vec();
        if let Some(at) = own.iter().position(|a| a == "--out-dir").map(|i| i + 1).filter(|i| *i < own.len()) {
            let out = part.join("out");
            let _ = fs::create_dir_all(&out);
            own[at] = out.into_os_string();
        }
        match Command::new(rustc).args(&own).current_dir(part).stderr(file).spawn() {
            Ok(child) => running.push((child, said)),
            Err(e) => {
                eprintln!("clorus: cannot run rustc: {e}");
                return 1;
            }
        }
    }
    let (mut rejected, mut killed) = (false, false);
    for (child, _) in &mut running {
        match child.wait() {
            Ok(status) if status.success() => {}
            Ok(status) if status.code().is_none() => killed = true,
            _ => rejected = true,
        }
    }
    if killed {
        eprintln!("{KILLED}");
        return 1;
    }
    if !rejected {
        return passed_on(Command::new(rustc).args(args));
    }
    let (mut seen, stderr) = (HashSet::new(), std::io::stderr());
    let mut out = stderr.lock();
    for (_, said) in &running {
        let Ok(file) = fs::File::open(said) else { continue };
        for line in std::io::BufReader::new(file).lines().map_while(Result::ok) {
            if seen.insert(line.clone()) {
                let _ = writeln!(out, "{line}");
            }
        }
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_keep_every_line_where_it_is_and_deal_out_the_probes() {
        let lib_rs = "header\nfn base() {}\nfn p1() {\n}\nfn p2() {}\nfn p3() {}\n";
        let lines = vec![(2, 2, "base".to_string()), (3, 4, "p1".to_string()), (5, 5, "p2".to_string()), (6, 6, "p3".to_string())];
        let (p1, p2, p3) = ("p1".to_string(), "p2".to_string(), "p3".to_string());
        let parts = split(lib_rs, &lines, &[&p1, &p2, &p3], 2);
        let (ten, nine) = (" ".repeat(10), " ".repeat(9));
        assert_eq!(parts[0], format!("header\nfn base() {{}}\nfn p1() {{\n}}\n{ten}\nfn p3() {{}}\n"));
        assert_eq!(parts[1], format!("header\nfn base() {{}}\n{nine}\n \nfn p2() {{}}\n{ten}\n"));
        assert!(parts.iter().all(|part| part.len() == lib_rs.len() && part.lines().count() == lib_rs.lines().count()));
    }
}
