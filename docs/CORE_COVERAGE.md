# clojure.core coverage

Measured on 2026-12-13 by compiling a call to each of the 679 public vars of
Clojure 1.12's `clojure.core` with the Clorus compiler (both engines share
the front end). A name counts as present when the compiler resolves it.
Counts updated as vars are implemented.

| | Vars |
|---|---:|
| `clojure.core` total | 679 |
| Present in Clorus | 413 |
| Missing, to implement | 188 |
| Missing, JVM-only (excluded) | 78 |

Present does not yet mean correct: each present var still needs parity
cases run against JVM Clojure (see `tests/parity/`). Known defects in
present vars are listed at the end.

## Missing, to implement

Implement in Clorus (`stdlib/clorus/`) unless the operation needs the
runtime kernel (allocation, printing, numeric primitives, concurrency).

### Printing and output (15)

`*in*` `*flush-on-newline*` `*print-dup*` `*print-length*` `*print-level*` `*print-meta*` `*print-namespace-maps*` `*print-readably*` `print-dup` `print-method` `print-simple` `char-escape-string` `char-name-string` `read-line` `with-in-str`

### Numbers and coercion (6)

`numerator` `denominator` `ratio?` `rational?` `rationalize` `bigint`

### Collections and sequences (27)

`any?` `bounded-count` `distinct?` `hash-combine` `hash-ordered-coll` `hash-unordered-coll` `mix-collection-hash` `list*` `partitionv` `partitionv-all` `random-sample` `rand-nth` `replicate` `sequence` `shuffle` `splitv-at` `vector-of` `eduction` `halt-when` `iteration` `seque` `to-array` `to-array-2d` `into-array` `object-array` `seq-to-map-for-destructuring` `destructure`

### Typed arrays (the engine data path) (32)

`aclone` `aget` `alength` `amap` `areduce` `aset` `aset-boolean` `aset-byte` `aset-char` `aset-double` `aset-float` `aset-int` `aset-long` `aset-short` `boolean-array` `booleans` `byte-array` `bytes` `bytes?` `char-array` `chars` `double-array` `doubles` `float-array` `floats` `int-array` `ints` `long-array` `longs` `make-array` `short-array` `shorts`

### State, concurrency and references (24)

`add-watch` `remove-watch` `get-validator` `set-validator!` `pmap` `pcalls` `pvalues` `locking` `io!` `sync` `agent-errors` `await1` `clear-agent-errors` `error-handler` `error-mode` `restart-agent` `send-off` `set-error-handler!` `set-error-mode!` `release-pending-sends` `ref-history-count` `ref-max-history` `ref-min-history` `*agent*`

### Vars, namespaces and evaluation (46)

`*1` `*2` `*3` `*e` `*file*` `*command-line-args*` `*assert*` `*clojure-version*` `*data-readers*` `*default-data-reader-fn*` `*read-eval*` `*reader-resolver*` `*repl*` `*suppress-read*` `alias` `bound-fn` `bound-fn*` `bound?` `definline` `eval` `find-keyword` `get-thread-bindings` `in-ns` `intern` `load` `load-file` `load-string` `loaded-libs` `ns-imports` `ns-map` `ns-unalias` `ns-unmap` `pop-thread-bindings` `push-thread-bindings` `refer` `refer-clojure` `remove-ns` `requiring-resolve` `special-symbol?` `test` `thread-bound?` `var-set` `with-bindings` `with-bindings*` `with-local-vars` `clojure-version`

### Identity, types and keywords (20)

`ident?` `qualified-ident?` `qualified-keyword?` `qualified-symbol?` `simple-ident?` `simple-keyword?` `simple-symbol?` `uuid?` `parse-uuid` `random-uuid` `uri?` `inst?` `inst-ms` `inst-ms*` `Inst` `default-data-readers` `tagged-literal` `tagged-literal?` `reader-conditional` `reader-conditional?`

### Reader and evaluation strings (5)

`read` `read-string` `read+string` `unquote` `unquote-splicing`

### Functions and control (5)

`time` `extend` `extenders` `make-hierarchy` `Throwable->map`

### Taps and files (6)

`add-tap` `remove-tap` `tap>` `file-seq` `line-seq` `xml-seq`

### Other (2)
`re-groups` `re-matcher`

## Other namespaces

`clojure.*` `clorus.*`
maps `clojure.string` to `clorus.string`, and so on, in `require` and in
qualified symbols.

- `clojure.string`: all 21 public vars, with Java's `split` and
  replacement (`$1`) rules (`stdlib/clojure/string.clr`,
  `tests/stdlib/test-clojure-string.clr`).
- `clojure.set`, `clojure.walk`: present, not yet audited var by var.
- `clojure.test`, `clojure.edn`, `clojure.pprint`, `clojure.data`: missing.

## Excluded: JVM-only

These name Java classes, JVM compilation or JVM-specific machinery, and
have no meaning in a native language. Typed arrays are *not* excluded:
they are listed above, backed by native buffers.

- **Java classes, interop and proxies:** `->ArrayChunk` `->Eduction` `->Vec` `->VecNode` `->VecSeq` `-cache-protocol-fn` `-reset-methods` `..` `EMPTY-NODE` `accessor` `add-classpath` `bases` `bean` `cast` `class?` `construct-proxy` `create-struct` `defstruct` `definterface` `enumeration-seq` `gen-class` `gen-interface` `get-proxy-class` `import` `init-proxy` `iterator-seq` `memfn` `method-sig` `munge` `namespace-munge` `primitives-classnames` `print-ctor` `proxy` `proxy-call-with-super` `proxy-mappings` `proxy-name` `proxy-super` `resultset-seq` `StackTraceElement->vec` `struct` `struct-map` `supers` `update-proxy` `PrintWriter-on` `find-protocol-impl` `find-protocol-method`
- **JVM compilation and class loading:** `*allow-unresolved-vars*` `*compile-files*` `*compile-path*` `*compiler-options*` `*fn-loader*` `*source-path*` `*use-context-classloader*` `*verbose-defrecords*` `*warn-on-reflection*` `compile` `with-loading-context` `load-reader`
- **Chunked sequences (a JVM performance detail):** `chunk` `chunk-append` `chunk-buffer` `chunk-cons` `chunk-first` `chunk-next` `chunk-rest` `chunked-seq?`
- **Java streams and executors:** `stream-into!` `stream-reduce!` `stream-seq!` `stream-transduce!` `set-agent-send-executor!` `set-agent-send-off-executor!` `send-via`
- **Java numeric tower (BigDecimal, MathContext, Ratio):** `*math-context*` `bigdec` `biginteger` `decimal?` `with-precision`

## Known defects in present vars

- `/` of two longs that do not divide evenly gives a double; Clojure gives
  a ratio (`(/ 1 3)` is `1/3`). Clorus has no ratio type yet.
- Recursion deeper than the native stack aborts the process; Clojure
  throws a catchable `StackOverflowError`.
- `defmulti :hierarchy` is rejected: there is one global hierarchy and no
  `make-hierarchy` yet.
- `isa?` relates types only through `derive`: `(isa? Long Number)` is
  false, where Clojure follows the class hierarchy.
- `class` gives a short name (`Long`, `PersistentVector`) where Clojure
  gives the class (`java.lang.Long`); error messages that name a class
  follow `class`.
- Collection functions validate their arguments eagerly (`ensure-coll`,
  `ensure-fn`): `(map inc 5)` throws when called, where Clojure's lazy
  seq throws when realized. Each function's audit against Clojure makes
  it lazy as Clojure's.
- `range` is a lazy seq: `(counted? (range 3))` is false, and `count` and
  `reduce` walk it, where Clojure's range is a counted type that reduces
  without building a seq.
- `subvec` of a vector copies it (O(n)); Clojure's is O(1). (`pop` is
  O(log n), as Clojure's.)
- Transients edit by replacing their collection with the persistent
  result of each operation: they behave as Clojure's, but are only as fast
  as persistent updates, where Clojure's edit their nodes in place.
- Direct calls of a `defn` test one flag before calling the compiled
  function, and go through the var once its root has been replaced, so
  redefinition is visible to them as in Clojure; about 6% on a call-heavy
  benchmark.
