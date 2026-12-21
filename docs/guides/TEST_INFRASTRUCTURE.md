# Test infrastructure

How Clorus is tested, and which command to run for what.

| What | Command | Covers |
|---|---|---|
| Language suite | `./tests/run_all_tests.sh` | Every `.clr` file under `tests/{language,stdlib,compiler,integration}`, on both engines (JIT and AOT), plus REPL and runtime-noise regressions |
| Clojure parity | `python3 tests/parity/run_core_parity.py` | `tests/parity/core_cases.json`: expressions whose Clorus results must match JVM Clojure's |
| Rust unit tests | `cargo test --workspace --release` | Lexer, parser, macro expansion, destructuring, code generation, runtime |
| Everything | `./scripts/test/run-all.sh` | All of the above, with a report in `test-reports/` |
| Memory checks | see `docs/DEBUGGING_MEMORY.md` | The suite on the `debug-rc` build (double frees), ThreadSanitizer, AddressSanitizer |

Build first, with the workspace flag so the runtime archive the AOT engine
links is rebuilt too: `cargo build --release --workspace`.

## The language suite

Runner settings, engines and parallelism are described in `tests/README.md`.
The suite runs test files in parallel and takes about two minutes on a
12-thread machine.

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
`test-*-clojure.clr` are written this way, and say so in their header.

Failures are appended to `test_failures.log` with the file and engine.

## Project tests

`tests/projects/NAME.sh` tests the CLI on whole projects: the suite copies
`tests/projects/NAME/` to a temporary directory and runs the script there,
with `$CLORUS` naming the compiler. Its output, with timings shown as `Ns`,
must be `NAME.out` exactly; `tests/run_all_tests.sh --bless-projects` writes
it there instead. `libraries` covers path and `.clip` dependencies,
`clorus test`, `run`, `build` and `pack`.

## Metrics

`tests/generate_metrics.sh` and `tests/generate_dashboard.py` collect suite
results into JSON and an HTML dashboard. Generated status pages live under
`docs/generated/` (`python3 scripts/docs/build_status.py`).
