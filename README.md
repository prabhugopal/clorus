<p align="center"><img src="docs/logo/clorus.svg" alt="" width="128"></p>

# Clorus

[![CI](https://github.com/prabhugopal/clorus/actions/workflows/ci.yml/badge.svg)](https://github.com/prabhugopal/clorus/actions/workflows/ci.yml)

Clorus is Clojure, compiled to native code. It is implemented in Rust and
compiles through LLVM, with no JVM: a program runs at once under a JIT, or
builds to a standalone executable. Clojure code runs on it unchanged, and
Rust crates are its host library, as Java's are Clojure's.

**Status: pre-beta.** The language and its standard library behave as
Clojure's: every `clojure.core` var that means something without the JVM is
there (627; the 52 JVM-only ones are listed with their reasons in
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
`clojure.test` tests. [Getting started](docs/guides/GETTING_STARTED.md)
walks through each step, and every command is described in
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

A Rust crate is added as with Cargo, and imported in `ns`:

```bash
clorus add uuid --features v4
```

```clojure
(ns my-app.core
  (:rust [uuid::Uuid]))

(def id (Uuid/new-v4))
(str id)                          ; "67e55044-10b1-426f-9247-bb680e5fe0c8"
(.get-version-num id)             ; methods, as Clojure calls Java's
(Uuid/parse-str "nope")           ; raises, with uuid's own message
(rust/std::cmp::max 3 9)          ; any path, no import needed
```

Arguments and results convert to and from Clojure data (numbers, strings,
vectors, maps, sets, `Option`, `Result`); any other Rust value is a handle
that `str`, `=` and `hash` understand. Clorus generates the glue and `rustc`
checks it, caching the result, so a run that makes no new kind of call
never waits for `rustc`. Calling Rust needs Cargo and rustc
([rustup](https://rustup.rs)); nothing else in Clorus does, and an
executable built with `clorus build` runs without them. Methods, Rust's
borrowing rules, generics, closures, Rust traits implemented with `reify`,
async functions as Clojure futures, streams as seqs, Clorus data as serde data and Rust values as data (`datafy`), `rust/try`, inline Rust (`rust/defn`)
and typed crate contracts (`.clri`) are in
[`docs/RUST_INTEROP.md`](docs/RUST_INTEROP.md).

## The repository

```
crates/
  clorus-syntax/    reader, parser, destructuring, the class table
  clorus-codegen/   LLVM IR generation (inkwell)
  clorus-runtime/   values, persistent collections, STM, agents, channels, the runtime library
  clorus/           loading programs: macro expansion, the JIT session, the compiled-code caches
  clorus-cli/       the `clorus` command
  clorus-repl/      the REPL
  clorus-interop/   the boundary Rust adapters convert values through
examples/           projects: Rust interop, tokio, smol, serde, pest, gpui, channels
stdlib/clojure/     clojure.core and Clojure's other namespaces, written in Clorus
stdlib/clorus/      Clorus's own namespaces: clorus.http, clorus.net, clorus.error
stdlib/rust.clrs    the Rust interop forms: rust/try, rust/defn
tests/              both engines, error snapshots, REPL transcripts, parity with Clojure
docs/               start at docs/README.md
```

The test suite is `tests/run_all_tests.sh`; it runs every test on the JIT
and ahead of time, and CI runs it on macOS and Linux. See
[`docs/README.md`](docs/README.md) for the rest of the documentation.

## License

MIT; see [`LICENSE`](LICENSE).
