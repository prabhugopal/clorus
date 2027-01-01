//! Checking probes against the dependencies the bridge is built with, on
//! several cores. Cargo runs `rustc` for the bridge crate through the
//! host's executable (`RUSTC_WORKSPACE_WRAPPER`, see `as_rustc_wrapper`),
//! for two things:
//!
//! - A check is a release build whose bridge crate is only type-checked
//!   (its `--emit` without `link`): the dependencies are compiled once,
//!   as the bridge build that follows uses them, not once more only for
//!   their metadata as `cargo check` compiles them.
//! - `rustc` type-checks a crate on one thread, and a probe it rejects is
//!   the slow part (what it says of a method a type lacks is looked for
//!   in every crate's traits), so a large batch is split into parts
//!   checked at once: copies of the bridge crate, each with its share of
//!   the probes and the others' lines left blank, so what `rustc` says of
//!   each is at the line, in the file (`src/lib.rs`), it has in the
//!   whole; said once each.
//!
//! The wrapper also records how Cargo ran `rustc` for the bridge crate
//! (`Recorded`): the checks after the first, of a crate with the same
//! manifest, run it so, without Cargo, which would spend about a second
//! each finding every dependency up to date.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// Set for the Cargo run of a check, for the wrapper.
const PROBING_ENV: &str = "CLORUS_PROBING";

/// Where the wrapper writes how Cargo ran `rustc` for the bridge crate
/// (see `Recorded`): set for the Cargo run of a check.
const RECORD_ENV: &str = "CLORUS_PROBE_RECORD";

/// The file, in the bridge crate's directory, a check's `rustc` is
/// recorded to.
const RECORD_FILE: &str = "probe-rustc.json";

/// Where the parts of a check are (one directory each, as `0`, `1`, ...),
/// for the wrapper: set only for a check that has them.
const PARTS_ENV: &str = "CLORUS_PROBE_PARTS";

/// What the bridge crate is given in a check, past Cargo's own arguments:
/// a configuration no build has, so Cargo keeps what a check leaves apart
/// from what a build of the same source does.
pub(crate) const PROBING_ARGS: &[&str] = &["--cfg", "clorus_probe", "--check-cfg", "cfg(clorus_probe)"];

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

/// The wrapper Cargo runs `rustc` through for a check: none without the
/// host's executable, or with the user's own `RUSTC_WORKSPACE_WRAPPER`.
fn wrapper() -> Option<&'static PathBuf> {
    WRAPPER.get().filter(|_| std::env::var_os("RUSTC_WORKSPACE_WRAPPER").is_none_or(|w| w.is_empty()))
}

/// The most parts a batch can be checked in: 1 when checks cannot be
/// split (see `wrapper`).
pub(crate) fn most_parts() -> usize {
    if wrapper().is_none() {
        return 1;
    }
    std::env::var("CLORUS_PROBE_JOBS").ok().and_then(|n| n.parse().ok()).filter(|n: &usize| *n > 0).unwrap_or_else(|| {
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        MOST_PARTS.min(cores.div_ceil(2)).max(1)
    })
}

/// How many parts `probes` probes are checked in.
fn parts_for(probes: usize) -> usize {
    (probes / FEWEST_PER_PART).clamp(1, most_parts())
}

/// Prepare a check of `lib_rs` in the bridge crate at `dir` through the
/// wrapper: its parts written, when its `probes` (among the adapters at
/// `lines`) are enough for more than one (and none left from an earlier
/// check). The environment Cargo is run with, given `PROBING_ARGS`; none
/// without a wrapper, the check then `cargo check`.
pub(crate) fn probing(dir: &Path, lib_rs: &str, lines: &[(usize, usize, String)], probes: &[&String]) -> Result<Option<Vec<(&'static str, OsString)>>, String> {
    let root = dir.join(PARTS_DIR);
    if root.exists() {
        fs::remove_dir_all(&root).map_err(|e| format!("cannot remove {}: {e}", root.display()))?;
    }
    let _ = fs::remove_file(dir.join(RECORD_FILE));
    let Some(wrapper) = wrapper() else { return Ok(None) };
    let mut env = vec![
        ("RUSTC_WORKSPACE_WRAPPER", wrapper.clone().into_os_string()),
        (PROBING_ENV, OsString::from("1")),
        (RECORD_ENV, dir.join(RECORD_FILE).into_os_string()),
    ];
    let parts = parts_for(probes.len());
    if parts > 1 {
        for (part, source) in split(lib_rs, lines, probes, parts).into_iter().enumerate() {
            let src = root.join(part.to_string()).join("src");
            fs::create_dir_all(&src).map_err(|e| format!("cannot create {}: {e}", src.display()))?;
            fs::write(src.join("lib.rs"), source).map_err(|e| format!("cannot write {}: {e}", src.display()))?;
        }
        env.push((PARTS_ENV, root.into_os_string()));
    }
    Ok(Some(env))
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

/// When Cargo ran this process as the `rustc` wrapper of a check (see
/// `probing`): run `rustc` as asked, the bridge crate's type-checked only,
/// as its parts when it has them, and the exit code to end with. None for
/// any other start. A host that lets checks run through it calls it
/// before anything else.
pub fn as_rustc_wrapper() -> Option<i32> {
    std::env::var_os(PROBING_ENV)?;
    let mut args = std::env::args_os().skip(1);
    let rustc = args.next()?;
    let args: Vec<OsString> = args.collect();
    let bridge = args.windows(2).any(|pair| pair[0] == "--crate-name" && pair[1] == crate::CRATE);
    // An argument file would hold the output directory and what is
    // emitted out of reach: checked as Cargo asked, built in full.
    let by_file = args.iter().any(|a| a.to_string_lossy().starts_with('@'));
    if !bridge || by_file {
        return Some(passed_on(Command::new(&rustc).args(&args)));
    }
    let args = type_checked(args);
    if let (Some(file), Some(recorded)) = (std::env::var_os(RECORD_ENV), Recorded::of(&rustc, &args)) {
        if let Ok(json) = serde_json::to_vec(&recorded) {
            let _ = fs::write(file, json);
        }
    }
    match std::env::var_os(PARTS_ENV).map(PathBuf::from).filter(|parts| parts.join("0").is_dir()) {
        Some(parts) => Some(in_parts(&rustc, &args, &parts)),
        None => Some(passed_on(Command::new(&rustc).args(&args))),
    }
}

/// How Cargo ran `rustc` for the bridge crate in a check, its emit made a
/// check's: the arguments, directory, and what Cargo sets in its
/// environment for a crate (its package's variables, `OUT_DIR`, where
/// libraries are found), never the rest of it.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Recorded {
    rustc: String,
    args: Vec<String>,
    dir: String,
    env: Vec<(String, String)>,
}

impl Recorded {
    fn of(rustc: &OsString, args: &[OsString]) -> Option<Recorded> {
        let text = |s: &OsString| s.to_str().map(str::to_string);
        let set_by_cargo = |name: &str| {
            name.starts_with("CARGO_PKG_")
                || name.starts_with("CARGO_MANIFEST_")
                || matches!(
                    name,
                    "CARGO" | "CARGO_CRATE_NAME" | "CARGO_PRIMARY_PACKAGE" | "CARGO_RUSTC_CURRENT_DIR" | "OUT_DIR" | "PATH" | "DYLD_FALLBACK_LIBRARY_PATH" | "DYLD_LIBRARY_PATH" | "LD_LIBRARY_PATH"
                )
        };
        Some(Recorded {
            rustc: text(rustc)?,
            args: args.iter().map(text).collect::<Option<_>>()?,
            dir: std::env::current_dir().ok()?.to_str()?.to_string(),
            env: std::env::vars_os().filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?))).filter(|(k, _)| set_by_cargo(k)).collect(),
        })
    }

    /// Read what the wrapper of the last Cargo run of a check in the
    /// bridge crate at `dir` recorded, if it did.
    pub(crate) fn read(dir: &Path) -> Option<Recorded> {
        serde_json::from_slice(&fs::read(dir.join(RECORD_FILE)).ok()?).ok()
    }

    /// Run `rustc` as recorded, through the wrapper, with the parts `env`
    /// (from `probing`) names: what it said as Cargo would have said it,
    /// each message `rustc` gave as Cargo's `compiler-message` on stdout.
    pub(crate) fn run(&self, env: &[(&'static str, OsString)], waiting: Option<fn()>) -> std::io::Result<std::process::Output> {
        let wrapper = wrapper().ok_or_else(|| std::io::Error::other("no rustc wrapper"))?;
        let mut command = Command::new(wrapper);
        command.arg(&self.rustc).args(&self.args).current_dir(&self.dir).envs(self.env.iter().map(|(k, v)| (k, v)));
        command.env_remove(PARTS_ENV).env_remove(RECORD_ENV).envs(env.iter().filter(|(k, _)| *k != RECORD_ENV).map(|(k, v)| (k, v)));
        let output = crate::building::output_while(&mut command, waiting)?;
        let (stdout, stderr) = as_cargo_says(&output.stderr);
        Ok(std::process::Output { status: output.status, stdout, stderr })
    }
}

/// What `rustc` said on stderr (`--error-format=json`) as Cargo says it:
/// each diagnostic as a `compiler-message` line for stdout; what is not
/// JSON (the wrapper's own lines) for stderr; the rest (artifacts,
/// unused crates) dropped.
fn as_cargo_says(said: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let (mut stdout, mut stderr) = (String::new(), String::new());
    for line in String::from_utf8_lossy(said).lines() {
        match serde_json::from_str::<serde_json::Value>(line) {
            Ok(message) if message["$message_type"] == "diagnostic" => {
                stdout.push_str(&serde_json::json!({ "reason": "compiler-message", "message": message }).to_string());
                stdout.push('\n');
            }
            Ok(_) => {}
            Err(_) => {
                stderr.push_str(line);
                stderr.push('\n');
            }
        }
    }
    (stdout.into_bytes(), stderr.into_bytes())
}

/// `args` with what they emit made what a check does: the crate's
/// metadata and what else they asked for but code (`link`, `obj`, ...).
fn type_checked(mut args: Vec<OsString>) -> Vec<OsString> {
    let checked = |kinds: &str| {
        let mut kept: Vec<&str> = kinds.split(',').filter(|kind| matches!(kind.split('=').next(), Some("dep-info" | "metadata"))).collect();
        if !kept.iter().any(|kind| kind.starts_with("metadata")) {
            kept.push("metadata");
        }
        kept.join(",")
    };
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].to_string_lossy().into_owned();
        if let Some(kinds) = arg.strip_prefix("--emit=") {
            args[i] = OsString::from(format!("--emit={}", checked(kinds)));
        } else if arg == "--emit" && i + 1 < args.len() {
            args[i + 1] = OsString::from(checked(&args[i + 1].to_string_lossy()));
            i += 1;
        }
        i += 1;
    }
    args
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

    #[test]
    fn what_rustc_said_is_said_as_cargo_says_it() {
        let said = concat!(
            r#"{"$message_type":"diagnostic","message":"no method","level":"error","spans":[]}"#, "\n",
            r#"{"$message_type":"artifact","artifact":"x.rmeta","emit":"metadata"}"#, "\n",
            "clorus: rustc was killed by a signal\n",
        );
        let (stdout, stderr) = as_cargo_says(said.as_bytes());
        let line: serde_json::Value = serde_json::from_slice(&stdout).unwrap();
        assert_eq!(line["reason"], "compiler-message");
        assert_eq!(line["message"]["level"], "error");
        assert_eq!(String::from_utf8(stdout).unwrap().lines().count(), 1);
        assert_eq!(String::from_utf8(stderr).unwrap(), format!("{KILLED}\n"));
    }

    #[test]
    fn a_check_emits_metadata_and_never_code() {
        let args = |list: &[&str]| list.iter().map(OsString::from).collect::<Vec<_>>();
        assert_eq!(type_checked(args(&["--crate-name", "x", "--emit=dep-info,link", "-C", "opt-level=3"])), args(&["--crate-name", "x", "--emit=dep-info,metadata", "-C", "opt-level=3"]));
        assert_eq!(type_checked(args(&["--emit", "link,obj=a.o"])), args(&["--emit", "metadata"]));
        assert_eq!(type_checked(args(&["--emit=dep-info=x.d,metadata"])), args(&["--emit=dep-info=x.d,metadata"]));
    }
}
