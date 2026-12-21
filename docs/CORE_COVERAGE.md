# clojure.core coverage

Measured by `scripts/core-coverage.sh`: every public var of Clojure 1.12's
`clojure.core` is listed in `tests/coverage/clojure-core-1.12.txt` as a var
Clorus defines, a form its compiler handles, or excluded (JVM-only), and
the script resolves each var in a Clorus program. Run it to update the
counts below.

| | Vars |
|---|---:|
| `clojure.core` total | 679 |
| Present in Clorus | 592 |
| Missing, to implement | 13 |
| Missing, JVM-only (excluded) | 74 |

Present does not yet mean correct: each present var still needs parity
cases run against JVM Clojure (see `tests/parity/`). Known defects in
present vars are listed at the end.

## Missing, to implement

Implement in Clorus (`stdlib/clojure/core.clr`) unless the operation needs the
runtime kernel (allocation, printing, numeric primitives, concurrency).

### Typed arrays (the engine data path) (1)

`vector-of` (a persistent vector of primitives, with its own type)

### Reader and evaluation strings (4)

`read` `read+string` `unquote` `unquote-splicing`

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
- `clojure.edn`: `read-string`, with `:eof`, `:readers` and `:default`
  (`stdlib/clojure/edn.clr`, `tests/language/test-read-string.clr`);
  `read`, which reads from a reader, is missing with core's `read`.
- `clojure.test`: all its public vars (`deftest`, `is`, `are`, `testing`,
  fixtures, `run-tests` and the rest, with the `report` and `assert-expr`
  multimethods to extend), with Clojure's report maps and summary
  (`stdlib/clojure/test.clr`, `tests/stdlib/test-clojure-test.clr`). It
  differs where Clojure's leans on the JVM: an error in a test shows as
  Clorus shows an uncaught one, not a JVM stack trace
  (`*stack-trace-depth*` has no effect); tests run in the order they are
  defined; fixtures are kept by `clojure.test`, not in the namespace's
  metadata.
- `clojure.template`: `apply-template`, `do-template`.
- `clojure.pprint`, `clojure.data`: missing.

## Excluded: JVM-only

These name Java classes, JVM compilation or JVM-specific machinery, and
have no meaning in a native language. Typed arrays are *not* excluded:
they are listed above, backed by native buffers.

- **Java classes, interop and proxies:** `->ArrayChunk` `->Eduction` `->Vec` `->VecNode` `->VecSeq` `-cache-protocol-fn` `-reset-methods` `..` `EMPTY-NODE` `accessor` `add-classpath` `bean` `cast` `construct-proxy` `create-struct` `defstruct` `definterface` `enumeration-seq` `gen-class` `gen-interface` `get-proxy-class` `import` `init-proxy` `iterator-seq` `memfn` `method-sig` `munge` `namespace-munge` `primitives-classnames` `print-ctor` `proxy` `proxy-call-with-super` `proxy-mappings` `proxy-name` `proxy-super` `resultset-seq` `StackTraceElement->vec` `struct` `struct-map` `update-proxy` `PrintWriter-on` `find-protocol-impl` `find-protocol-method`
- **JVM compilation and class loading:** `*allow-unresolved-vars*` `*compile-files*` `*compile-path*` `*compiler-options*` `*fn-loader*` `*source-path*` `*use-context-classloader*` `*verbose-defrecords*` `compile` `with-loading-context` `load-reader`
- **Chunked sequences (a JVM performance detail):** `chunk` `chunk-append` `chunk-buffer` `chunk-cons` `chunk-first` `chunk-next` `chunk-rest` `chunked-seq?`
- **Java streams and executors:** `stream-into!` `stream-reduce!` `stream-seq!` `stream-transduce!` `set-agent-send-executor!` `set-agent-send-off-executor!` `send-via`
- **Java numeric tower (BigDecimal, MathContext):** `*math-context*` `bigdec` `biginteger` `decimal?` `with-precision`

## Known defects in present vars

- References (atoms, refs, agents, vars) have Clojure's watches,
  validators and metadata, and transactions and agents behave as
  Clojure's (`tests/language/test-state-concurrency.clr`). A ref keeps no
  history: a transaction that conflicts runs again rather than reading a
  past value, so `ref-history-count` is always 0 (`:min-history` and
  `:max-history` are kept and returned). `locking` takes a value's
  monitor as Java does; values `identical?` share one. A failed future's
  `deref` throws an `ExecutionException` (kind `:execution`) caused by
  what it threw, as Clojure's. A promise or future prints with the class
  `clojure.lang.Promise` or `clojure.lang.Future`, where Clojure's names a
  generated class (`clojure.core$promise$reify__8621`). `Thread/sleep`,
  `System/nanoTime`, `System/currentTimeMillis` and `(Object.)` work as
  Clojure code uses them; other static methods and constructors of
  `java.lang` classes do not.

- Numbers are Clojure's longs, doubles, BigInts (`1N`) and ratios (`1/2`),
  with Clojure's result kinds and promotion (`tests/language/test-numbers-exact.clr`).
  There is no BigDecimal (`1.5M` is a read error; `bigdec`, `decimal?`
  are excluded), no `Integer` or `Float` (an `int` or `float` is a long or
  a double), and no `BigInteger`: `numerator` and `denominator` give a
  long when it fits, else a BigInt, where Clojure's give a BigInteger
  (printed without `N`). Reading a ratio with a zero denominator (`1/0`)
  is a read error; Clojure's reader throws the ArithmeticException.
- `read-string` has no `{:read-cond :preserve}` yet (it comes with `read`
  and `read+string`), and no `#=`; its platform feature is `:clorus`, not
  `:clj`.
- `print-method` and `print-dup` dispatch as Clojure's, on a value's
  `:type` metadata or its class, through `isa?` (a method for an
  interface, `clojure.lang.IPersistentVector`, prints every vector). An
  exception prints as Clojure prints one, `#error {:cause ... :via [...]
  :trace [...]}`. `print-dup` writes what `print-method` writes:
  Clojure's adds reader forms such as `#=(...)`, which Clorus does not
  read. `*flush-on-newline*` is always in effect, since Clorus's writers
  write through. `str` of a tagged literal names its record's class,
  `clojure.core.TaggedLiteral@...`, where Clojure's is
  `clojure.lang.TaggedLiteral@...`.
- `*in*` is a reader of stdin or of a string (`with-in-str`), with
  `read-line` and the `.readLine` and `.read` methods; `read` from `*in*`
  comes with the reader group.
- `.method` calls (`(.write w s)`, `(. x m)`) call a method a type,
  record or reify defines, or the few host methods Clorus's own values
  have: a writer's `write`, `append`, `flush` and `close`, a reader's
  `readLine` and `read`, and `toString` and `equals` on any value.
- `uri?` is false for every value: Clorus has no URI type.
- `#inst` reads an instant with millisecond precision, as Clojure's
  default reader (a `java.util.Date`) keeps it; `str` of one is Java's
  `Date.toString`, in the local time zone.
- A function value does not know its name, as a Clojure fn does: a call
  of one with the wrong number of arguments through a var names the var
  (`Wrong number of args (1) passed to: clojure.core/update`), but through
  a local it says `passed to function`.
- Namespaces changed at run time (`alias`, `refer`, `ns-unmap`,
  `refer-clojure`, `in-ns` and the rest) change what the runtime keeps,
  which `resolve`, `ns-map` and the rest see; code already compiled is not
  compiled again. A top-level `(in-ns 'x)` changes the namespace the forms
  after it compile in, and the REPL compiles each form in whatever `*ns*`
  is then, as Clojure's compiler does; a file built ahead of time cannot
  follow an `in-ns` hidden inside another form. `create-ns` makes a
  namespace that refers `clojure.core`, as `ns` does (Clojure's refers
  nothing until `refer-clojure`). `ns-imports` is always empty: Clorus has
  no classes.
- `load-file`, `load` and `requiring-resolve` (for a namespace not yet
  loaded) need the compiler, as `eval` does. `load` finds a lib by its
  path in the source paths, as `require` finds it by name.
- `destructure` is Clojure's, as data for macros; `let` and `fn`
  destructure in the compiler.
- `macroexpand` and `macroexpand-1` are functions, as Clojure's: they
  expand a macro named in `*ns*` (`user` while `-main` runs), and skip
  Clojure's `.method` and `Class.` interop forms, which Clorus has no use for.
- `eval` and `load-string` need the compiler: they work under
  `clorus run` and in the REPL, on the thread that loads the program. A
  program built ahead of time does not include the compiler (it would
  carry LLVM), and there they raise `:unsupported`; so do calls from a
  `future` or another thread.
- Recursion deeper than the native stack aborts the process; Clojure
  throws a catchable `StackOverflowError`.
- Classes are named by symbols of their simple names: `class` gives
  `Long`, `PersistentVector`, `ArithmeticException` where Clojure gives
  the class `java.lang.Long`, and `str` of an exception starts with its
  simple name (`ArithmeticException: Divide by zero`). A qualified class
  symbol names the same class (`(= (class 1) java.lang.Long)`), so code
  that compares classes runs unchanged. `Throwable->map`'s `:type` is
  the class (`ArithmeticException`), where Clojure's is a symbol of its
  full Java name.
  `class?`, `supers`, `bases`, `instance?`, `isa?` and `catch` follow
  Java's hierarchy of the classes Clorus has (`clojure_syntax`'s class
  table); `supers` of a class holds those of its supers Clorus models,
  not every interface the JVM class implements.
- An exception's stack (`Throwable->map`'s `:at` and `:trace`, and how it
  prints) holds the places it was thrown out of, recorded as it is
  thrown: one created and not yet thrown has none, where the JVM records
  where it was created.
- Error messages are Clorus's own, naming no Java class; what kind of
  error each is matches Clojure, so a `catch` of the class Clojure throws
  catches it (`ex-kind` returns it; see docs/design/ERRORS.md).
- Collection functions validate their arguments eagerly (`ensure-coll`,
  `ensure-fn`): `(map inc 5)` throws when called, where Clojure's lazy
  seq throws when realized. Each function's audit against Clojure makes
  it lazy as Clojure's.
- `range` is a lazy seq: `(counted? (range 3))` is false, and `count` and
  `reduce` walk it, where Clojure's range is a counted type that reduces
  without building a seq.
- Metadata inside quoted data is lost: `(meta '^:foo [1])` is nil where
  Clojure's is `{:foo true}`, and Clojure's reader adds `:line` and
  `:column` to quoted lists. Syntax-quote keeps it; quote should build its
  data from the reader's forms as syntax-quote does.
- `subvec` of a vector copies it (O(n)); Clojure's is O(1). (`pop` is
  O(log n), as Clojure's.)
- Transients edit by replacing their collection with the persistent
  result of each operation: they behave as Clojure's, but are only as fast
  as persistent updates, where Clojure's edit their nodes in place.
- Direct calls of a `defn` test one flag before calling the compiled
  function, and go through the var once its root has been replaced, so
  redefinition is visible to them as in Clojure; about 6% on a call-heavy
  benchmark.
