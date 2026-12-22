# Clorus

[![CI](https://github.com/prabhugopal/clorus/actions/workflows/ci.yml/badge.svg)](https://github.com/prabhugopal/clorus/actions/workflows/ci.yml)

Clorus is Clojure, compiled to native code. It is implemented in Rust and
compiles through LLVM, with no JVM: a program runs at once under a JIT, or
builds to a standalone executable. Clojure code runs on it unchanged, and
Rust crates are its host library, as Java's are Clojure's.

**Status: pre-beta.** The language and its standard library behave as
Clojure's: every `clojure.core` var that means something without the JVM is
there (619; the 60 JVM-only ones are listed with their reasons in
[`docs/CORE_COVERAGE.md`](docs/CORE_COVERAGE.md)), and the tests run
unchanged on Clojure 1.12 as well. What beta still needs is in
[`docs/BETA.md`](docs/BETA.md).

## Quick start

You need Rust and LLVM 18 (`brew install llvm@18`, then
`export LLVM_SYS_181_PREFIX=$(brew --prefix llvm@18)`).

```bash
git clone https://github.com/prabhugopal/clorus.git
cd clorus
scripts/install/install.sh              # builds, installs into ~/.clorus, checks the install
export PATH="$HOME/.clorus/bin:$PATH"
```

```bash
clorus new my-app && cd my-app
clorus run            # Hello, World!
clorus test           # Ran 1 tests containing 1 assertions.
clorus build          # target/my-app, a native executable
clorus repl
```

A project is laid out as a Leiningen app: `src/my_app/core.clrs` holds
`(ns my-app.core)` and its `-main`, and `test/my_app/core_test.clrs` its
`clojure.test` tests. Every command is described in
[`docs/guides/CLI_REFERENCE.md`](docs/guides/CLI_REFERENCE.md).

## The language

It is Clojure: persistent collections, destructuring, macros with
syntax-quote, protocols, records, types and multimethods, lazy seqs and
transducers, atoms, refs with STM, agents and futures, `clojure.core.async`
(go blocks compile to native state machines that park without holding a
thread), ratios, BigInts and BigDecimals, exceptions with Clojure's classes,
and `clojure.string`, `set`, `walk`, `edn`, `pprint`, `data`, `test`, `math`
and `java.io`.

```clojure
(ns shapes.core
  (:require [clojure.core.async :refer [go <!!]]))

(defprotocol Shape (area [s]))
(defrecord Circle [r] Shape (area [_] (* Math/PI r r)))

(defn -main [& _]
  (println (map area [(->Circle 1) (->Circle 2)]))
  (println (<!! (go (reduce + (range 10))))))
```

What differs from Clojure, because there is no JVM, is listed in
[`docs/reference/LANGUAGE_SPEC.md`](docs/reference/LANGUAGE_SPEC.md): Java
interop is the common `String`, `Math`, `Character`, `Long`, `System` and
`java.io` calls, not arbitrary classes, and class names are Clorus's own
(`ArithmeticException`, not `java.lang.ArithmeticException`). Errors point
at the form that failed, with the source line underlined.

## Rust interop

A Rust crate is a dependency in `Clorus.toml`, imported in `ns`:

```toml
[rust-dependencies]
libm = { version = "0.2", interface = "interfaces/libm.clri" }
```

```clojure
(ns my-app.core
  (:rust [libm :as m]))

(m/sin 0.0)   ; => 0.0
```

Free functions and methods over numbers, strings and handles to Rust
values are bridged, `Option` and `Result` included: a Rust `Err` is a
`RuntimeException` with its message. A `.clri` file is the crate's
interface, as an `.mli` is an OCaml module's. Making this as direct as
using a Java library from Clojure (`clorus add`, generics, no interface
needed for the common case) is the next milestone; see
[`docs/RUST_INTEROP.md`](docs/RUST_INTEROP.md).

## The repository

```
crates/
  clorus-syntax/    reader, parser, macro expansion, the class table
  clorus-codegen/   LLVM IR generation (inkwell)
  clorus-runtime/   values, persistent collections, STM, agents, channels, the runtime library
  clorus/           loading programs: the JIT session, the compiled-code caches
  clorus-cli/       the `clorus` command
  clorus-repl/      the REPL
  clorus-ffi-gen/   the Rust bridge generator
  clorus-types/     the types the bridge maps between
stdlib/clojure/     clojure.core and Clojure's other namespaces, written in Clorus
stdlib/clorus/      Clorus's own namespaces: clorus.http, clorus.net, clorus.error
tests/              both engines, error snapshots, REPL transcripts, parity with Clojure
docs/
```

The test suite is `tests/run_all_tests.sh`; it runs every test on the JIT
and ahead of time, and CI runs it on macOS and Linux. See
[`docs/README.md`](docs/README.md) for the rest of the documentation.

## License

MIT
