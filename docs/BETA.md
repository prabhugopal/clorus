# Clorus beta: what it means and how we get there

Clorus reaches **beta** when a Clojure developer can rely on it the way they
rely on Clojure: core behaviour matches Clojure, errors are exceptions with
useful messages and never silent wrong answers, programs that run today
keep running, and Rust crates can be used directly. Beta is reached when
every exit criterion below is met and checked by CI. It is not a date.

After beta, the language and the public core API change only additively,
as in Clojure. Breaking changes need a deprecation release first.

## Exit criteria

### 1. Core behaves like Clojure, measured against Clojure
- [ ] Every `clojure.core` var that is meaningful without the JVM is
      implemented. The list of excluded JVM-only vars (class loading,
      `gen-class`, arrays of Java objects, `proxy`, ...) is written down,
      each with its reason.
- [ ] Each implemented var has parity cases in `tests/parity/`, run against
      JVM Clojure by `run_core_parity.py` on both engines: normal use, the
      `nil`/empty cases, and the error cases.
- [ ] Printing (`str`, `pr-str`, `println`, `prn`) matches Clojure for every
      value kind.
- [ ] Reader: every Clojure literal and reader macro that does not name a
      JVM class parses identically.

### 2. Errors are exceptions, never silent
- [ ] Wrong arity, calling a non-function, type errors in arithmetic and
      collections, and I/O failures raise exceptions with Clojure-style
      messages. No operation returns `nil` in place of an error.
      *(Calls done in `test-call-errors`; arithmetic and collection
      errors to do.)*
- [ ] Runtime exceptions have the `ex-info` shape: `ex-message` and
      `ex-data` work on all of them. *(Done.)*
- [ ] Exceptions propagate to the nearest `try` from any depth, and `let`,
      `binding`, `dosync` and go blocks clean up on the way. *(Done:
      `test-exception-propagation`.)*
- [ ] Compile errors and uncaught exceptions report file, line and column.

### 3. Nothing crashes
- [ ] LLVM verifier on every build. *(Done.)*
- [ ] The test suite passes under AddressSanitizer, and the concurrency
      tests under ThreadSanitizer, in CI.
- [ ] Reader and compiler are fuzzed: no input crashes the compiler.
- [ ] Zero known crash bugs, on macOS and Linux.

### 4. Fast enough to build real software
- [ ] No debug tracking in normal builds; correct atomic reference counts
      with no global lock (`PERFORMANCE_PLAN.md` step 1).
- [ ] Type-hinted numeric code compiles to unboxed native arithmetic
      (`PERFORMANCE_PLAN.md` step 3), within 3× of Rust on the benchmark set.
- [ ] Benchmarks run in CI and fail on regressions.

### 5. Rust is first-class
- [ ] `clorus add <crate>` and `(:rust [crate::Item :as X])`, with methods,
      generics, `Result`/`Option` and safe handles (`RUST_INTEROP.md`,
      milestones M0–M3).
- [ ] Rust dependencies flow through Clorus packages: an application never
      redeclares a library's Rust dependencies.

### 6. Tooling a Clojure developer expects
- [ ] REPL stable on macOS and Linux.
- [ ] nREPL server, so CIDER, Calva and Cursive connect.
- [ ] `clorus new`, `build`, `run`, `test`, `add` documented and tested.
- [ ] A language reference and a getting-started guide that match the
      implementation.

### 7. Engineering hygiene
- [ ] CI on macOS and Linux: build, both engines, parity, unit tests,
      sanitizers, benchmarks.
- [ ] Zero compiler warnings.
- [ ] Semantic versioning, a changelog, and the stability policy above.

## Order of work

1. **Foundation:** correctness fixes (in progress), debug tracking out of
   normal builds, sanitizers, CI.
2. **Core coverage:** audit all 679 `clojure.core` vars, implement the
   missing ones (in Clorus where possible, Rust only for kernel
   primitives), and grow the parity corpus to cover each one.
3. **Rust interop** M0–M3.
4. **Compiler middle layer:** typed IR, unboxed numerics, automatic
   reference-count placement, optimization.
5. **Tooling:** nREPL, error locations, docs.
