# Clorus documentation

**Status.** [BETA.md](BETA.md) says what beta means and how far Clorus is
from it. [CORE_COVERAGE.md](CORE_COVERAGE.md) lists every `clojure.core`
var, measured from the code by `scripts/core-coverage.sh`.
[VISION.md](VISION.md) says what Clorus is for.

The same documentation, as a site, is built from these files by
[`site/`](../site/README.md).

**Using Clorus**

- [Getting started](guides/GETTING_STARTED.md): install, a first project, run, test, build, the REPL, a Rust crate
- [The `clorus` command](guides/CLI_REFERENCE.md): projects, `Clorus.toml`, run, build, test, the REPL
- [Language reference](reference/LANGUAGE_SPEC.md): Clojure as Clorus implements it, and where it differs
- [Rust interop](RUST_INTEROP.md): calling Rust crates, closures, contracts, inline Rust
- [Interop build costs](benchmarks/interop-build.md): what Rust interop costs a build, measured, and what follows
- [Libraries and packages](guides/PACKAGES.md)
- [Linking system libraries](guides/LINKING.md)
- [Debugging memory](guides/DEBUGGING_MEMORY.md): the reference-count checking build

**Working on Clorus**

- [Architecture](ARCHITECTURE.md): the pipeline and the crates
- [Testing](guides/TESTING.md)
- Design: [memory](design/MEMORY.md), [lazy sequences](design/LAZY_SEQUENCES.md),
  [errors](design/ERRORS.md), [performance](design/PERFORMANCE.md),
  [compute and graphics](design/COMPUTE.md)
