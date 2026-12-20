# Stdlib Layout

Clojure's own namespaces keep Clojure's names and live under
`stdlib/clojure/`; Clorus' additional libraries live under `stdlib/clorus/`.
A namespace's file is its name with `.` as `/`.

| Namespace | File |
|---|---|
| `clojure.core` | `stdlib/clojure/core.clr` |
| `clojure.string` | `stdlib/clojure/string.clr` |
| `clojure.set` | `stdlib/clojure/set.clr` |
| `clojure.walk` | `stdlib/clojure/walk.clr` |
| `clorus.lazy` | `stdlib/clorus/lazy.clr` |
| `clorus.http` | `stdlib/clorus/http.clr` |

`clorus.core`, `clorus.string`, `clorus.set` and `clorus.walk` are other
names for the `clojure.*` namespaces of the same name.

Notes:

- `clojure.core` is the root namespace: every namespace refers its vars, and
  a namespace's own definitions shadow them. Code without an `ns` form is in
  `user`, as in Clojure.
- `core.clr` defines the core macros (`when`, `cond`, `->`, `for`, ...) as
  Clojure does, as macros that run when the code using them compiles.
- REPL, `run`, and `build` load `core.clr` one form at a time. A definition
  may only use definitions that occur earlier in the file, and a macro whose
  syntax-quote builds vectors, maps or sets comes after `vector`, `hash-map`
  and `hash-set`; use the normal public API rather than a compiler-only
  shortcut.
- The public-surface inventory and the process for adding a core function are
  maintained in [`docs/design/STDLIB_SURFACE_AUDIT.md`](../docs/design/STDLIB_SURFACE_AUDIT.md).
