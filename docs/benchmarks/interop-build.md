# What Rust interop costs a build

Measured with `scripts/bench/interop-build.sh` on 2026-12-24, and again on
2026-12-25 after the probing changes (PR #4), on macOS 15 (x86-64, release
compiler), with the Rust project tests as the programs.
Crates were already fetched, so "cold" means a fresh `target/`, not a
fresh Cargo cache. Peak memory is the largest single process of the step,
child processes (`cargo`, `rustc`) included.

## Results

`rust-bridge` (a local crate, std, traits, reifies, closures, iterators,
generic calls; about 60 Rust calls). Both columns run the same program, the
test as it was before PR #4:

| Step | Before PR #4 | After PR #4 |
|---|---:|---:|
| first run (cold) | 337 s, 5,935 MB | 155 s, 479 MB |
| run again, nothing changed | 1.5 s, 120 MB | 1.5 s, 120 MB |
| run after adding one Rust call | 162 s, 4,590 MB | 21 s, 342 MB |
| `clorus build` | 14 s, 328 MB | 14 s, 344 MB |
| the executable | 0.4 s, 7 MB | 0.4 s, 7 MB |
| REPL: a first new Rust call | 13.6 s | 13.0 s |
| REPL: a second new Rust call | 13.2 s | 12.6 s |

Peak memory is now below 500 MB at every step, where it reached 5.9 GB.

PR #4 also added ten generic calls to the test (generic arguments with
different bounds, and `zip` on vectors). With them, the test now takes
184–195 s cold, 30–33 s after adding a call, 20–29 s to build and 18–20 s
for a REPL call, peaking at 500 MB. Most of the extra build time is one
call, `(rust/std::iter::zip [1 2] (identity 2))`: the kind of its second
argument is known only when it runs, so the bridge holds `zip` for each
way it could be passed, ten iterator types with their methods. Knowing
more types before running (next, below) is what shrinks this.

`rust-serde` (serde and serde_json, few calls):

| Step | Before PR #4 | After PR #4 |
|---|---:|---:|
| first run (cold) | 30 s, 213 MB | 27–28 s, 219 MB |
| run again, nothing changed | 0.9 s, 111 MB | 0.9 s, 109 MB |
| run after adding one Rust call | 41 s, 1,344 MB | 6–7 s, 148 MB |
| `clorus build` | 4 s, 190 MB | 4.6 s, 182 MB |
| the executable | 0.3 s, 5 MB | 0.3 s, 5 MB |
| REPL: a first new Rust call | 4.0 s | 3.4–3.8 s |
| REPL: a second new Rust call | 4.3 s | 3.3 s |

Ranges are repeated runs; the machine was busy, and one `rust-serde` build
took 15 s that its repeats did not.

Files stay small: the `rust-bridge` executable is 10.3 MB, each bridge
library the JIT loads is at most 4.6 MB, and all of `target/` is 115–136 MB.

## Where the time and memory went

Measured before PR #4. Adding one new call to the settled `rust-bridge`
project, with every Cargo run logged:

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
3. **A copied project settles again from the start** (fixed since: see
   What follows). What `rustc`
   settled is kept while the local crates' files are unchanged, judged by
   their modification times, so a copy, a fresh clone or a restored CI
   cache loses it all. Judged by content, it would be kept.
4. **The bridge is built in full each time it changes** (about 11 s for
   `rust-bridge`), twice for a new call; see below.

Two bugs found on the way:

- Fixed in PR #4: `(rust/std::iter::zip [1 2] [3 4])` was refused:
  argument 1 "must be a collection of reifies of geo::Gauge or ...". A
  vector of integers was never tried as one of `i64`.
- Still open: once, a cold run failed after 406 s with "the project's Rust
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

That table misleads. The function added was a plain one; a program's new
call adds an adapter, and then incremental compilation saves almost
nothing. Measured on 2026-12-25 in the settled `rust-bridge` bridge
(about 200 adapters), each step's build of the bridge crate alone:

| Change, then build with `incremental = true` | Build |
|---|---:|
| a comment | 1.6 s |
| a plain or a trivial `#[no_mangle]` function | 2.0 s |
| one more adapter | 16.6 s |
| one more adapter, each adapter in a module of its own | 17.0 s |
| one more adapter, ThinLTO off (`-C lto=off`) | 13.0 s |

`rustc -Z time-passes` on the adapter build: 14.1 of 16.7 s are LLVM,
ThinLTO 7.1 s and its optimization passes 7.2 s. A new adapter has
`rustc` optimize nearly the whole crate again, whatever its modules. A
`cargo check` between builds, as probing runs, costs no reuse (1.7 s
after one). Whole runs, `main` against the bridge built incrementally for
`clorus run` and the REPL:

| Step | `main` | incremental |
|---|---:|---:|
| `rust-bridge`: run after adding one Rust call | 29.7 s | 27.2 s |
| `rust-bridge`: REPL, a new Rust call | 18.4 s | 18.2 s |
| `rust-serde`: run after adding one Rust call | 6.0 s | 5.7 s |
| `rust-serde`: REPL, a new Rust call | 3.4 s | 3.0–3.7 s |

So the bridge is not built incrementally: a setting that saves nothing
measurable is not kept. A new REPL call in `rust-bridge` is two builds of
the whole bridge (17.6 s and 20.8 s) around four method checks (1.3–1.6 s
each).

## What follows

1. Done in PR #4: each generic argument is settled on its own where
   `rustc` names its type, so ways add up instead of multiplying; a
   collection is tried as a `Vec` of its items' kind; what is left is
   checked in batches, which caps memory; an argument written as a literal
   is passed only as its kind.
2. Done in PR #4: methods are checked only on types a probe has named,
   each distinct type once; a type an earlier candidate already is, is
   named and not checked again. In `rust-bridge`, 187 candidate types are
   30 distinct ones, and its 42 methods are checked on those 30 alone.
3. Done: locals bound to a known kind (by `let`, or proved numbers) are
   passed only as their kind, as literals are. What was settled is kept
   across copies: local crates are judged by content, and the bridge's
   keys leave out where they are. A copy of the settled `rust-bridge` now
   runs in 2.3 s; it settled again in about 200 s. Not done: values
   returned by Rust calls, measured to reach few generic calls (no arms in
   `rust-bridge`, 4 in a gpui program).
4. Done: the restart was not Clorus's to fix. The dependency library is
   keyed by what it is built from, Clorus's interop crate included, and
   that crate's source was being edited while the run measured. A process
   loads the library once (a second would be a second copy of every
   crate), so a change during a run is refused, now saying what may have
   changed; judging sources by content, a checkout that changes nothing no
   longer counts as a change.
5. Not done: building the bridge incrementally, measured to save nothing
   once a build adds an adapter (see The bridge's own build). What would:
   build only the new adapters, into a small library of their own beside
   the ones loaded (the JIT already loads each build's library beside the
   last), so a new call compiles its own few adapters instead of all of
   them. Parked: a restart then needs the small libraries kept, or one
   built whole; an executable still links one whole library.
