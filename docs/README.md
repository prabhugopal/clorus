# Clorus documentation

**Status.** [BETA.md](BETA.md) says what beta means and how far Clorus is
from it. [CORE_COVERAGE.md](CORE_COVERAGE.md) lists every `clojure.core`
var, measured from the code by `scripts/core-coverage.sh`.

**Using Clorus**

- [The `clorus` command](guides/CLI_REFERENCE.md): projects, `Clorus.toml`, run, build, test, the REPL
- [Language reference](reference/LANGUAGE_SPEC.md): Clojure as Clorus implements it, and where it differs
- [Libraries and packages](guides/PACKAGES.md)
- [Rust interop](RUST_INTEROP.md)
- [Debugging memory](DEBUGGING_MEMORY.md): the reference-count checking build

**Working on Clorus**

- [Compiler architecture](COMPILER_ARCHITECTURE.md)
- [Performance](PERFORMANCE_PLAN.md): measured costs and the plan
- [Tests](guides/TEST_INFRASTRUCTURE.md), and how they are [organized](guides/TEST_ORGANIZATION.md)
- Design records: [errors](design/ERRORS.md), [lazy sequences](design/LAZY_SEQUENCE_FOUNDATION.md),
  [reference counting](design/RC_VS_GC_DECISION.md), [compute and graphics](design/COMPUTE.md)
- [Vision](vision/VISION.md)

The Rust interop documents under `design/`, `features/` and `guides/`
describe today's bridge generator; they are being replaced by the interop
milestones in [RUST_INTEROP.md](RUST_INTEROP.md). The `gui/` documents
belong to Coral, the GUI toolkit built on Clorus.
