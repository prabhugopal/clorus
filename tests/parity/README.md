# Core Parity Harness

This directory provides a parity harness to compare pure `clojure.core`-style
expressions across Clojure, Clorus JIT, and Clorus AOT.

## Run

```bash
python3 tests/parity/run_core_parity.py
```

Optional:

```bash
CLORUS_BIN=./target/release/clorus python3 tests/parity/run_core_parity.py
```

Run one Clorus engine while investigating a failure:

```bash
python3 tests/parity/run_core_parity.py --engines jit
python3 tests/parity/run_core_parity.py --engines aot
```

## Scope

The default corpus is `core_cases.json`. The runner evaluates each expression
on JVM Clojure (`clj` or `clojure`), then checks the result with `=` on both
Clorus engines using the JVM's `pr-str` output as the expected literal.
Use small, deterministic results. Bound infinite inputs with `take`.
To check printing, return the string produced by `pr-str` or `str` explicitly.

For timing-sensitive errors, use separate cases for construction and first
use. For example, `(map inc 5)` and `(filter odd? 5)` both return without
throwing; asking for the first item raises `IllegalArgumentException`.
Catch the specific exception and return a keyword so the comparison checks
the error kind without relying on host-specific messages. Never return the
lazy value itself for a construction test: the reference printer forces it.

`--cases FILE` runs another corpus, in the same format, instead of
`core_cases.json`.
