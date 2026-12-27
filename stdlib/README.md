# Stdlib Layout

Clojure's own namespaces keep Clojure's names and live under
`stdlib/clojure/`; Clorus' additional libraries live under `stdlib/clorus/`.
A namespace's file is its name with `.` as `/`.

- `stdlib/clojure/`: `clojure.core`, `clojure.core.async`, `clojure.string`,
  `clojure.set`, `clojure.walk`, `clojure.edn`, `clojure.math`,
  `clojure.test`, `clojure.template`, `clojure.data`, `clojure.pprint`,
  `clojure.repl` and `clojure.java.io`. `clojure.set`, `clojure.walk` and `clojure.pprint` are
  Clojure's own source.
- `stdlib/clorus/`: `clorus.net` (TCP sockets), `clorus.http` (an HTTP
  server) and `clorus.error` (an error's kind).

Each `clojure.X` also answers to the name `clorus.X`.

Notes:

- `clojure.core` is the root namespace: every namespace refers its vars, and
  a namespace's own definitions shadow them. Code without an `ns` form is in
  `user`, as in Clojure.
- `core.clrs` defines the core macros (`when`, `cond`, `->`, `for`, ...) as
  Clojure does, as macros that run when the code using them compiles.
- REPL, `run`, and `build` load `core.clrs` one form at a time. A definition
  may only use definitions that occur earlier in the file, and a macro whose
  syntax-quote builds vectors, maps or sets comes after `vector`, `hash-map`
  and `hash-set`; use the normal public API rather than a compiler-only
  shortcut.
- What is present, missing or excluded, var by var, is in
  [`docs/CORE_COVERAGE.md`](../docs/CORE_COVERAGE.md), measured by
  `scripts/core-coverage.sh`. A new function is tested against Clojure's
  answers: a test file that also runs unchanged on Clojure 1.12.
