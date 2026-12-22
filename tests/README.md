# Clorus Test Suite

## Structure

- **language/** - Language feature tests (conditionals, loops, functions, etc.)
- **compiler/** - Compiler-specific tests (parser, codegen, etc.)
- **stdlib/** - Standard library tests (core.clrs, set.clrs, lazy.clrs)
- **integration/** - Integration and system tests (REPL, keyboard, etc.)

## Running Tests

```bash
# Run all Clorus language tests (both engines)
CLORUS_TEST_ENGINES="jit aot" ./tests/run_all_tests.sh

# Run all Clorus tests (JIT only)
CLORUS_TEST_ENGINES="jit" ./tests/run_all_tests.sh

# Override clorus binary (useful in CI/local builds)
CLORUS_BIN=./target/release/clorus CLORUS_TEST_ENGINES="jit aot" ./tests/run_all_tests.sh

# Ahead-of-time engine only
CLORUS_TEST_ENGINES="aot" ./tests/run_all_tests.sh

# Default run (uses script defaults)
./tests/run_all_tests.sh

# Run all tests (Rust unit tests and this suite)
make test

# Run specific test
clorus build tests/language/test-vectors.clrs
./target/test-vectors
```

Every (test file, engine) pair is an independent job, run
`CLORUS_TEST_JOBS` at a time (default: all but two logical CPUs); results are
reported in the same order as a sequential run. Other settings:
`CLORUS_TEST_TIMEOUT_SECONDS` (default 20, per job) and `CLORUS_TEST_ISOLATE`
(default 1: separate cargo/tmp directories per engine).

`clorus run` and `clorus repl` use JIT by default. The test matrix above keeps
AOT engine parity checked continuously.

## Writing Tests

Test files should be named `test-<feature>.clrs` and placed in the
appropriate subdirectory based on what they're testing.
