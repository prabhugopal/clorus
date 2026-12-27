# Testing

How Clorus is tested, and which command to run for what.

| What | Command | Covers |
|---|---|---|
| Language suite | `./tests/run_all_tests.sh` | Every `.clrs` file under `tests/{language,stdlib,compiler,integration}`, on both engines (JIT and AOT), plus REPL and runtime-noise regressions |
| Clojure parity | `python3 tests/parity/run_core_parity.py` | `tests/parity/core_cases.json`: expressions whose Clorus results must match JVM Clojure's |
| Math accuracy | `python3 tests/math/check_accuracy.py` (needs `mpmath`) | `Math`'s functions against Java's error bounds, with values exact to 300 bits; reports where they differ from JVM Clojure's (see `tests/math/README.md`) |
| Rust unit tests | `cargo test --workspace --release` | Lexer, parser, macro expansion, destructuring, code generation, runtime |
| Everything | `make test` | The Rust tests and the language suite |
| Memory checks | see [DEBUGGING_MEMORY.md](DEBUGGING_MEMORY.md) | The suite on the `debug-rc` build (double frees), ThreadSanitizer, AddressSanitizer |

Build first, with the workspace flag so the runtime archive the AOT engine
links is rebuilt too: `cargo build --release --workspace`.

## The test tree

| Folder | Contents |
|---|---|
| `tests/language/` | The language: special forms, macros, destructuring, protocols, concurrency, errors |
| `tests/stdlib/` | The standard library: `clojure.core` and the other namespaces |
| `tests/compiler/` | Compiler and code generation edge cases |
| `tests/integration/` | Small end-to-end programs |
| `tests/errors/` | Error snapshots: each program fails on purpose, and its stderr must match (see `tests/errors/README.md`) |
| `tests/repl/` | REPL sessions: input fed to `clorus repl`, output compared |
| `tests/projects/` | Whole projects driven through the CLI (below) |
| `tests/fixtures/` | Namespaces other tests require |
| `tests/parity/` | The differential harness against JVM Clojure |
| `tests/math/` | The check of `Math`'s accuracy against Java's bounds |
| `tests/coverage/` | Clojure's var list, for `scripts/core-coverage.sh` |

Rust unit tests live beside the code they test (`#[cfg(test)] mod tests`).

## The language suite

`./tests/run_all_tests.sh` runs every test on both engines. Each (file,
engine) pair is an independent job, `CLORUS_TEST_JOBS` at a time (default:
all but two logical CPUs), reported in the order a sequential run would
report them. Other settings:

| Variable | Default | |
|---|---|---|
| `CLORUS_BIN` | `./target/release/clorus` | The compiler to test |
| `CLORUS_TEST_ENGINES` | `jit aot` | The engines to run |
| `CLORUS_TEST_TIMEOUT_SECONDS` | 60 | Per job |
| `CLORUS_PROJECT_TIMEOUT_SECONDS` | 600 | Per command of a project test, which may build a Rust bridge from nothing |
| `CLORUS_TEST_ISOLATE` | 1 | Separate Cargo and temporary directories per engine |

The runner never stops at the first failure: it runs everything and prints
a summary, and that summary is the current count.

To run one test, from `tests/` (the suite's project):
`CLORUS_ENTRY_FILE=language/test-vectors.clrs clorus run` (add `--aot` for
the other engine).

A test is a namespace with a `-main`. It passes when the program exits 0 and
fails on a non-zero exit, which an uncaught exception causes. Tests assert
with a small local helper and throw on mismatch:

```clojure
(ns tests.language.test-example)

(defn assert-eq [label actual expected]
  (if (= actual expected)
    true
    (throw (ex-info (str "assert failed [" label "]")
                    {:expected expected :actual actual}))))

(defn -main [& _]
  (assert-eq "vector conj" (conj [1 2] 3) [1 2 3])
  "PASS")
```

A test that must fail to compile declares the expected message on a comment
line, and passes when compilation fails with that text:

```clojure
; EXPECT_COMPILE_ERROR: Unquote (~) can only be used inside syntax-quote
```

A test whose behavior differs by engine names the engines it runs on, and
the suite runs it only there; another file covers the other engine. `eval`
is the case: the JIT engine has the compiler, a program built ahead of time
does not.

```clojure
;; ENGINES: jit
```

Expected values come from JVM Clojure wherever behavior is Clojure's: run the
same expressions with `clojure -M file.clj` and copy the results. Tests named
`test-*-clojure.clrs` are written this way, and say so in their header.

Failures are appended to `test_failures.log` with the file, the engine
and the last 15 lines the test printed, so a failure seen once can still be
diagnosed; `CLORUS_TEST_FAILURES` names another file, for two suites run at
once.

## Project tests

`tests/projects/NAME.sh` tests the CLI on whole projects: the suite copies
`tests/projects/NAME/` to a temporary directory and runs the script there,
with `$CLORUS` naming the compiler. Its output, with timings shown as `Ns`,
must be `NAME.out` exactly; `tests/run_all_tests.sh --bless-projects` writes
it there instead. `libraries` covers path and `.clip` dependencies,
`clorus test`, `run`, `build` and `pack`.

## Coverage

`scripts/core-coverage.sh` measures which `clojure.core` vars Clorus has,
against Clojure's, and prints the counts `docs/CORE_COVERAGE.md` reports and the names still missing.
