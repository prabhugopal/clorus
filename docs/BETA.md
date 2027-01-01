# Clorus beta: what it means and how we get there

Clorus reaches **beta** when a Clojure developer can rely on it the way they
rely on Clojure: core behaviour matches Clojure, errors are exceptions with
useful messages and never silent wrong answers, programs that run today
keep running, and Rust crates can be used directly. Beta is reached when
every exit criterion below is met and checked by CI. It is not a date.

After beta, the language and the public core API change only additively,
as in Clojure. Breaking changes need a deprecation release first.

Status as of 2026-12-21: what is checked is backed by a test or a
measurement named beside it.

## Exit criteria

### 1. Core behaves like Clojure, measured against Clojure
- [x] Every `clojure.core` var that is meaningful without the JVM is
      implemented, and the JVM-only ones are listed, each with its reason.
      *(627 present, 0 missing, 52 excluded: `CORE_COVERAGE.md`, measured
      by `scripts/core-coverage.sh`.)*
- [ ] Each implemented var has parity cases run against JVM Clojure on both
      engines: normal use, the `nil`/empty cases, and the error cases.
      *(The [parity suite](../tests/parity/README.md) checks 304
      expressions, not 304 distinct vars. It covers lazy error timing, bounded
      ranges, metadata (quoted data's too) and collection edge cases. Per-var
      coverage of nil, empty and error cases is incomplete.)*
- [ ] Printing (`str`, `pr-str`, `println`, `prn`) matches Clojure for every
      value kind. *(Matches for every literal the reader reads; records,
      types and host objects not yet compared one by one.)*
- [x] Reader: every Clojure literal and reader macro that does not name a
      JVM class reads identically. *(Compared with Clojure 1.12 literal by
      literal; `tests/language/test-reader-literals.clrs`. Reader
      conditionals select `:clorus`, not `:clj`, by design.)*

### 2. Errors are exceptions, never silent
- [x] Wrong arity, calling a non-function, type errors in arithmetic and
      collections, and I/O failures raise exceptions of Clojure's classes.
      *(`test-call-errors`, `test-error-kinds`, `test-numbers-coercion`, the
      snapshots in `tests/errors/`.)*
- [x] `ex-message`, `ex-data` and `ex-cause` work on every exception, as
      Clojure's do. *(`test-ex-kind`, `test-exception-data-propagation`.)*
- [x] Exceptions propagate to the nearest `try` from any depth, and `let`,
      `binding`, `dosync` and go blocks clean up on the way; deep recursion
      throws a catchable `StackOverflowError`. *(`test-exception-propagation`,
      `test-stack-overflow`.)*
- [x] Compile errors and uncaught exceptions report file, line and column,
      with the source line. *(`tests/errors/*.stderr`.)*

### 3. Nothing crashes
- [x] LLVM verifier on every build.
- [ ] The test suite passes under AddressSanitizer, and the concurrency
      tests under ThreadSanitizer, in CI. *(The reference-count checking
      build, `debug-rc`, runs the whole suite with no double frees, but not
      in CI.)*
- [ ] Reader and compiler are fuzzed: no input crashes the compiler.
- [ ] Zero known crash bugs, on macOS and Linux. *(Open: the REPL's JIT
      crashes on Linux.)*

### 4. Fast enough to build real software
- [x] No debug tracking in normal builds; atomic reference counts with no
      global lock ([`design/PERFORMANCE.md`](design/PERFORMANCE.md) step 1).
- [ ] Type-hinted numeric code compiles to unboxed native arithmetic,
      within 3× of Rust on a benchmark set. *(Done for hints, `loop` locals
      and primitive calls between hinted functions: the spring benchmark
      runs at Rust's speed. No benchmark set yet.)*
- [ ] Collections within 2× of Clojure's. *(Not yet. Done: a native
      `range`, `reduce` through `IReduceInit`, transients that edit in
      place, Clojure's transient builders, and `conj`/`assoc` editing in
      place at a local's last read: those loops are 2–3× Clojure's.
      `reduce`, `map` and `filter` are still 2–16× slower and transients
      about 6×, from boxed numbers and var reads; [`design/PERFORMANCE.md`](design/PERFORMANCE.md),
      "Where it stands".)*
- [ ] Benchmarks run in CI and fail on regressions.

### 5. Rust is first-class
- [ ] `clorus add <crate>` and `(:rust [crate::Item :as X])`, with methods,
      generics, `Result`/`Option` and safe handles (`RUST_INTEROP.md`,
      milestones M0–M3). *(Today: functions and methods of crates with a
      `.clri` interface, `Result`/`Option`, and Rust errors as exceptions.)*
- [ ] Rust dependencies flow through Clorus packages: an application never
      redeclares a library's Rust dependencies.

### 6. Tooling a Clojure developer expects
- [ ] REPL stable on macOS and Linux. *(Stable on macOS.)*
- [ ] nREPL server, so CIDER, Calva and Cursive connect.
- [ ] `clorus new`, `build`, `run`, `test` and `add` documented and tested.
      *(All but `add`, which comes with interop M0: `guides/CLI_REFERENCE.md`;
      `tests/projects/libraries.sh` and `clorus-cli`'s unit tests.)*
- [x] A language reference and a getting-started guide that match the
      implementation. *(`reference/LANGUAGE_SPEC.md`, the README.)*

### 7. Engineering hygiene
- [ ] CI on macOS and Linux: build, both engines, parity, unit tests,
      sanitizers, benchmarks. *(All but sanitizers and benchmarks.)*
- [x] Zero compiler warnings. *(CI builds with `-D warnings`.)*
- [ ] Semantic versioning, a changelog, and the stability policy above.

## Order of work

1. **Rough edges** (in progress): the documentation matching the code,
   startup and compile caching (done), catchable stack overflow (done), the
   collection costs above.
2. **Rust interop** M0–M3.
3. **Tooling:** nREPL, the Linux REPL crash, sanitizers and benchmarks in
   CI, fuzzing.
4. **Compute and graphics:** unboxed types, typed arrays and kernels over
   one IR (`design/COMPUTE.md`).
5. **Optimization:** Copy-and-Patch compilation for fast startup, and the
   rest of [`design/PERFORMANCE.md`](design/PERFORMANCE.md).
