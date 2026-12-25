# What Rust interop costs a build

Measured with `scripts/bench/interop-build.sh` on 2026-12-24, on macOS 15
(x86-64, release compiler), with the Rust project tests as the programs.
Crates were already fetched, so "cold" means a fresh `target/`, not a
fresh Cargo cache. Peak memory is the largest single process of the step,
child processes (`cargo`, `rustc`) included.

## Results

`rust-bridge` (a local crate, std, traits, reifies, closures, iterators,
generic calls; about 60 Rust calls):

| Step | Wall (s) | Peak memory (MB) |
|---|---:|---:|
| first run (cold) | 337 | 5,935 |
| run again, nothing changed | 1.5 | 120 |
| run after adding one Rust call | 162 | 4,590 |
| `clorus build` | 14 | 328 |
| the executable | 0.4 | 7 |
| REPL: a first new Rust call | 13.6 | 325 (session) |
| REPL: a second new Rust call | 13.2 | |

`rust-serde` (serde and serde_json, few calls):

| Step | Wall (s) | Peak memory (MB) |
|---|---:|---:|
| first run (cold) | 30 | 213 |
| run again, nothing changed | 0.9 | 111 |
| run after adding one Rust call | 41 | 1,344 |
| `clorus build` | 4 | 190 |
| the executable | 0.3 | 5 |
| REPL: a first new Rust call | 4.0 | 157 (session) |
| REPL: a second new Rust call | 4.3 | |

Files stay small: the `rust-bridge` executable is 10.3 MB, each bridge
library the JIT loads is at most 4.6 MB, and all of `target/` is about
110 MB.

Runs that change nothing, executables and their memory are fine. Changing
the program's set of Rust calls is not: minutes, and gigabytes of memory.

## Where the time and memory go

Adding one new call to the settled `rust-bridge` project, with every
Cargo run logged:

| The call added | Time | Peak memory | What dominates |
|---|---:|---:|---|
| plain: `std::thread::available-parallelism` | 29 s | 359 MB | two full bridge builds, 11 s each |
| generic in one argument: `std::convert::identity` | 57 s | 455 MB | two bridge builds; methods on the new types |
| generic in two arguments: `std::iter::zip` | 149 s | 5.2 GB | one `cargo check` of 7,193 functions: 113 s, 5.0 GB |

A full settle (a run after the project was copied, see 3 below) made 60
Cargo runs, 51 of them `cargo check` probe rounds; every `cargo build`
stayed between 107 and 323 MB. The cost is probing, not compiling:

1. **Generic calls multiply their argument types.** For a call generic in
   two arguments, every way of passing the first argument is tried with
   every way of passing the second: strings, numbers, handles, reifies,
   closures of each number of parameters returning values or futures,
   hundreds or thousands of combinations a call. One such call alone is
   enough for gigabytes (`zip` above); settling 33 of them, one `cargo
   check` held 16,934 functions (8.1 MB of Rust), answered with 177 MB of
   errors, and took 382 s and 9.9 GB.
2. **Methods are probed on types before they are named.** Of 138
   candidate receiver types, 19 are distinct and 119 duplicates, but a
   type's methods are checked in the round that names it, so 10,007 of
   11,872 method checks (84%) were on duplicates.
3. **A copied project settles again from the start.** What `rustc`
   settled is kept while the local crates' files are unchanged, judged by
   their modification times, so a copy, a fresh clone or a restored CI
   cache loses it all. Judged by content, it would be kept.
4. **The bridge is built in full each time it changes** (about 11 s for
   `rust-bridge`), twice for a new call; see below.

Two bugs found on the way:

- `(rust/std::iter::zip [1 2] [3 4])` is refused: argument 1 "must be a
  collection of reifies of geo::Gauge or ...". A vector of integers is
  never tried as one of `i64`.
- Once, a cold run failed after 406 s with "the project's Rust
  dependencies changed since this program started: restart it". One run
  must never need a restart.

## The bridge's own build

Building the generated bridge crate directly with `cargo` (its
dependencies already built), with each `[profile.release]` change:

| Profile | Full rebuild | After adding one function | Library |
|---|---|---|---:|
| as generated | 9.7 s, 318 MB | 9.7 s, 325 MB | 4.6 MB |
| `incremental = true` | 1.3 s, 209 MB | 1.5 s, 235 MB | 4.5 MB |
| `opt-level = 1` | 11.0 s, 358 MB | 10.8 s, 357 MB | 5.2 MB |
| `opt-level = 1`, incremental | 1.2 s, 215 MB | 1.5 s, 247 MB | 5.2 MB |
| `codegen-units = 1` | 13.2 s, 279 MB | 13.4 s, 282 MB | 4.4 MB |

The incremental full rebuilds reuse the cache of their own dependency
build, so they understate a truly cold build; the "after adding one
function" column compares fairly. A lower `opt-level` is slower and
bigger, so the bridge keeps `opt-level = 3`.

## What follows

In this order, measured again with the script after each:

1. Settle each generic argument on its own where `rustc` names its type,
   so ways add up instead of multiplying, and try a collection as one of
   its elements' type; batch what is left, which caps memory.
2. Name new candidate types first, then check methods only on the
   distinct ones.
3. Keep what was settled across copies, judging local crates by content;
   fix both bugs.
4. Build the bridge incrementally for `clorus run` and the REPL, scoped to
   the bridge package (`[profile.release.package.clorus_bridge]`);
   executables are built as now.
