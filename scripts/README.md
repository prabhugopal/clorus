# Clorus scripts

Run from the repository root.

| Script | What it does |
|---|---|
| `scripts/build/build.sh` | Build the whole workspace (release), so the compiler and the runtime library it links match. |
| `scripts/install/install.sh [DIR]` | Build, then install the compiler, runtime library and standard library into `DIR` (default `~/.clorus`), keeping the previous install in `DIR/.previous`, and check the install by running and building a program. |
| `scripts/bench/interop-build.sh [PROJECT ...]` | Measure what Rust interop costs a project: cold and warm runs, a run after adding one Rust call, `clorus build`, the executable and new calls in the REPL, with wall time and peak memory (results: `docs/benchmarks/interop-build.md`). |
| `scripts/bench/numeric.sh [BENCHMARK ...]` | Run the numeric benchmarks (`benchmarks/numeric`: n-body, spectral norm, mandelbrot, fannkuch, matrix multiply, records of doubles) on Clorus (JIT and built), plain Rust and Clojure, and print a table of median times (results: `docs/benchmarks/numeric.md`). |
| `scripts/core-coverage.sh` | Measure `clojure.core` coverage: which vars of Clojure 1.12's `clojure.core` Clorus defines (see `docs/CORE_COVERAGE.md`). |

The test suite is `tests/run_all_tests.sh` (both engines, error snapshots,
REPL transcripts, library projects); parity with Clojure is
`tests/parity/run_core_parity.py`. See `docs/guides/TESTING.md`.
