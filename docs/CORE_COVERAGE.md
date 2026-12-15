# clojure.core coverage

Measured on 2026-12-13 by compiling a call to each of the 679 public vars of
Clojure 1.12's `clojure.core` with the Clorus compiler (both engines share
the front end). A name counts as present when the compiler resolves it.
Counts updated as vars are implemented.

| | Vars |
|---|---:|
| `clojure.core` total | 679 |
| Present in Clorus | 313 |
| Missing, to implement | 288 |
| Missing, JVM-only (excluded) | 78 |

Present does not yet mean correct: each present var still needs parity
cases run against JVM Clojure (see `tests/parity/`). Known defects in
present vars are listed at the end.

## Missing, to implement

Implement in Clorus (`stdlib/clorus/`) unless the operation needs the
runtime kernel (allocation, printing, numeric primitives, concurrency).

### Printing and output (20)

`printf` `format` `with-out-str` `*out*` `*err*` `*in*` `*flush-on-newline*` `*print-dup*` `*print-length*` `*print-level*` `*print-meta*` `*print-namespace-maps*` `*print-readably*` `print-dup` `print-method` `print-simple` `char-escape-string` `char-name-string` `read-line` `with-in-str`

### Numbers and coercion (51)

`double` `float` `long` `int?` `byte` `short` `char` `num` `numerator` `denominator` `ratio?` `rational?` `rationalize` `bigint` `integer?` `double?` `float?` `NaN?` `infinite?` `nat-int?` `neg-int?` `pos-int?` `parse-boolean` `parse-double` `parse-long` `rand` `rand-int` `unchecked-add` `unchecked-add-int` `unchecked-byte` `unchecked-char` `unchecked-dec` `unchecked-dec-int` `unchecked-divide-int` `unchecked-double` `unchecked-float` `unchecked-inc` `unchecked-inc-int` `unchecked-int` `unchecked-long` `unchecked-multiply` `unchecked-multiply-int` `unchecked-negate` `unchecked-negate-int` `unchecked-remainder-int` `unchecked-short` `unchecked-subtract` `unchecked-subtract-int` `*unchecked-math*` `max-key` `min-key`

### Collections and sequences (47)

`any?` `array-map` `associative?` `bounded-count` `counted?` `distinct?` `hash` `hash-combine` `hash-ordered-coll` `hash-unordered-coll` `mix-collection-hash` `indexed?` `key` `val` `list*` `map-entry?` `partitionv` `partitionv-all` `random-sample` `rand-nth` `replicate` `reversible?` `rseq` `rsubseq` `subseq` `seqable?` `sequence` `shuffle` `sorted-map` `sorted-map-by` `sorted-set` `sorted-set-by` `sorted?` `splitv-at` `vector-of` `eduction` `halt-when` `iteration` `lazy-cat` `seque` `to-array` `to-array-2d` `into-array` `object-array` `comparator` `seq-to-map-for-destructuring` `destructure`

### Typed arrays (the engine data path) (32)

`aclone` `aget` `alength` `amap` `areduce` `aset` `aset-boolean` `aset-byte` `aset-char` `aset-double` `aset-float` `aset-int` `aset-long` `aset-short` `boolean-array` `booleans` `byte-array` `bytes` `bytes?` `char-array` `chars` `double-array` `doubles` `float-array` `floats` `int-array` `ints` `long-array` `longs` `make-array` `short-array` `shorts`

### Transients (7)

`transient` `persistent!` `conj!` `assoc!` `dissoc!` `disj!` `pop!`

### State, concurrency and references (27)

`add-watch` `remove-watch` `get-validator` `set-validator!` `swap-vals!` `reset-vals!` `pmap` `pcalls` `pvalues` `locking` `io!` `sync` `agent-errors` `await1` `clear-agent-errors` `error-handler` `error-mode` `restart-agent` `send-off` `set-error-handler!` `set-error-mode!` `release-pending-sends` `shutdown-agents` `ref-history-count` `ref-max-history` `ref-min-history` `*agent*`

### Vars, namespaces and evaluation (64)

`*ns*` `*1` `*2` `*3` `*e` `*file*` `*command-line-args*` `*assert*` `*clojure-version*` `*data-readers*` `*default-data-reader-fn*` `*read-eval*` `*reader-resolver*` `*repl*` `*suppress-read*` `alias` `all-ns` `alter-var-root` `bound-fn` `bound-fn*` `bound?` `create-ns` `definline` `eval` `find-keyword` `find-ns` `find-var` `get-thread-bindings` `in-ns` `intern` `load` `load-file` `load-string` `loaded-libs` `ns-aliases` `ns-imports` `ns-interns` `ns-map` `ns-name` `ns-publics` `ns-refers` `ns-resolve` `ns-unalias` `ns-unmap` `pop-thread-bindings` `push-thread-bindings` `refer` `refer-clojure` `remove-ns` `requiring-resolve` `resolve` `special-symbol?` `test` `the-ns` `thread-bound?` `var-get` `var-set` `var?` `with-bindings` `with-bindings*` `with-local-vars` `with-redefs` `with-redefs-fn` `clojure-version`

### Identity, types and keywords (21)

`ident?` `qualified-ident?` `qualified-keyword?` `qualified-symbol?` `simple-ident?` `simple-keyword?` `simple-symbol?` `ifn?` `uuid?` `parse-uuid` `random-uuid` `uri?` `inst?` `inst-ms` `inst-ms*` `Inst` `default-data-readers` `tagged-literal` `tagged-literal?` `reader-conditional` `reader-conditional?`

### Reader and evaluation strings (5)

`read` `read-string` `read+string` `unquote` `unquote-splicing`

### Functions and control (6)

`memoize` `time` `extend` `extenders` `make-hierarchy` `Throwable->map`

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
- Maps print their entries sorted; Clojure prints maps of up to eight
  entries in insertion order.
- The reader rejects symbols ending in `'` (`+'`, `inc'`, `dec'`, `*'`, `-'`).
- Recursion deeper than the native stack aborts the process; Clojure
  throws a catchable `StackOverflowError`.
- The JIT prints the final value in Rust debug form (`=> Keyword(:ok)`).
- `defmulti :hierarchy` is rejected: there is one global hierarchy and no
  `make-hierarchy` yet.
- `isa?` relates types only through `derive`: `(isa? Long Number)` is
  false, where Clojure follows the class hierarchy.
- Macros are templates, not code. A `defmacro` body is a syntax-quoted
  form whose `~x`, `~@xs` and `name#` are filled in; Clojure runs the body
  as ordinary code at expansion time. Macros that compute their expansion
  (`reduce`, `cons`, `let` in the body) fail, and so do templates that put
  `~x` where the parser expects a binding (`` `(let [~name ...]) ``).
  `defmacro` parameters cannot be destructured.
- Syntax-quote does not qualify symbols: Clojure reads `` `(helper ~x) ``
  in namespace `a` as `(a/helper x)`, so the expansion calls `a`'s
  function wherever the macro is used. In Clorus the expansion only works
  where `helper` is visible.
