# clojure.core coverage

Measured by `scripts/core-coverage.sh`: every public var of Clojure 1.12's
`clojure.core` is listed in `tests/coverage/clojure-core-1.12.txt` as a var
Clorus defines, a form its compiler handles, or excluded (JVM-only), and
the script resolves each var in a Clorus program. Run it to update the
counts below.

| | Vars |
|---|---:|
| `clojure.core` total | 679 |
| Present in Clorus | 627 |
| Missing, to implement | 0 |
| Missing, JVM-only (excluded) | 52 |

Present does not yet mean correct: each present var still needs parity
cases run against JVM Clojure (see `tests/parity/`). Known defects in
present vars are listed at the end.

## Missing, to implement

None: every `clojure.core` var that is not JVM-only is present.

## Other namespaces

`clojure.*` `clorus.*`
maps `clojure.string` to `clorus.string`, and so on, in `require` and in
qualified symbols.

- `clojure.string`: all 21 public vars, with Java's `split` and
  replacement (`$1`) rules (`stdlib/clojure/string.clrs`,
  `tests/stdlib/test-clojure-string.clrs`).
- `clojure.set`, `clojure.walk`: Clojure 1.12's own source, unchanged
  (`tests/stdlib/test-clojure-set-walk.clrs`, answers recorded from Clojure).
- `clojure.edn`: `read-string` and `read` (from a reader), with `:eof`,
  `:readers` and `:default` (`stdlib/clojure/edn.clrs`,
  `tests/language/test-read-string.clrs`, `tests/language/test-read-streams.clrs`).
- `clojure.java.io`: `file`, `reader`, `writer` (`:append`), `copy`,
  `make-parents`, `delete-file`, `as-file` and `as-relative-path`, over
  Clorus's files (a `File` value with Java's methods: `getName`,
  `getParent`, `exists`, `isDirectory`, `list`, `listFiles`, `mkdirs`,
  `delete` and the rest), readers and writers
  (`stdlib/clojure/java/io.clrs`, `tests/language/test-file-io.clrs`).
  Text is UTF-8. Missing: `input-stream`, `output-stream`, `as-url`,
  `resource` and the `IOFactory` and `Coercions` protocols: Clorus has
  no byte streams, URLs or classpath resources yet.
- `clojure.core.async`: core.async 1.6's channels and buffers (fixed,
  sliding, dropping, promise), transducers on channels with `ex-handler`,
  `go`, `go-loop`, `<!`, `>!`, `alts!`, `alt!` and their blocking forms,
  `offer!`, `poll!`, `put!`, `take!`, `timeout`, `thread`, `onto-chan!`,
  `to-chan!`, `into`, `reduce`, `transduce`, `pipe`, `take`, `split`,
  `merge`, `map`, `pipeline` (and `-blocking`, `-async`), `mult`, `pub`
  and `mix` (`stdlib/clojure/core/async.clrs`, `tests/stdlib/test-core-async.clrs`).
  Go blocks are compiled state machines. Differences:
  `<!`, `>!` and `alts!` outside a go block are a compile error, not an
  `AssertionError` when run.
- `clojure.test`: all its public vars (`deftest`, `is`, `are`, `testing`,
  fixtures, `run-tests` and the rest, with the `report` and `assert-expr`
  multimethods to extend), with Clojure's report maps and summary
  (`stdlib/clojure/test.clrs`, `tests/stdlib/test-clojure-test.clrs`). It
  differs where Clojure's leans on the JVM: an error in a test shows as
  Clorus shows an uncaught one, not a JVM stack trace
  (`*stack-trace-depth*` has no effect); tests run in the order they are
  defined; fixtures are kept by `clojure.test`, not in the namespace's
  metadata.
- `clojure.template`: `apply-template`, `do-template`.
- `clojure.math`: all its public vars, as Clojure 1.11's: Java's `Math`
  functions on doubles (`stdlib/clojure/math.clrs`,
  `tests/language/test-host-methods.clrs`).
- `clojure.data`: `diff` and its protocols, ported from Clojure's source
  (`stdlib/clojure/data.clrs`, `tests/stdlib/test-clojure-data.clrs`).
- `clojure.datafy` and `clojure.core.protocols`' `Datafiable` and
  `Navigable`, as Clojure 1.12's: `datafy` and `nav`, extended by type or
  by a value's metadata (`:extend-via-metadata`), with references,
  exceptions and namespaces as data; a Rust value of a `Serialize` type is
  its data (`stdlib/clojure/datafy.clrs`, `stdlib/clojure/core/protocols.clrs`,
  `tests/stdlib/test-clojure-datafy.clrs`). Missing: `datafy` of a class
  (Clojure's reflection), and `clojure.core.protocols`' reduce protocols
  (`CollReduce`, `IKVReduce`): Clorus's `reduce` is the runtime's.
- `clojure.pprint`: Clojure 1.12's own source, unchanged (`pprint`, `cl-format`,
  `print-table`, `pp`, `write` and the dispatch tables;
  `tests/stdlib/test-clojure-pprint.clrs`, answers recorded from Clojure).

## Host classes

Clorus has no Java classes, but Clojure code calls some of their methods,
so these behave as Java's (`tests/language/test-host-methods.clrs`):

- `String`'s methods on strings (`.indexOf`, `.substring`, `.split`,
  `.replaceAll`, ...). Indexes and lengths count characters, where Java
  counts UTF-16 units: they differ only for characters outside the Basic
  Multilingual Plane.
- Static methods of `Math`, `Character`, `Integer`, `Long`, `Double`,
  `Boolean`, `String`, `System` and `Thread`: each `Class/method` is a
  function of the `clorus.compat.jvm` namespace, implemented in Rust
  (`Math/floor` is `clorus.compat.jvm/Math-floor`), so it can be passed as
  a value, as Clojure 1.12's method values can; one Clorus lacks is the
  compile error "No such static field or method". Programs never name the
  namespace. The [`clorus.compat.jvm`](reference/stdlib/clorus-compat-jvm.md)
  reference lists them all.
- `Math`'s functions of doubles, which `clojure.math`'s are: Clorus uses
  Rust's `libm` crate for the transcendental functions and targets
  reproducible results across the platforms it supports. CI checks every
  function's results bit for bit, on both engines, on Linux x86-64 and
  macOS ARM64 (`tests/language/test-math-reproducible.clrs`); Windows is
  not checked yet. Each result is within the error Java allows its `Math`
  (an ulp; 2 for `atan2`, 2.5 for `sinh`, `cosh` and `tanh`), checked
  against values exact to 300 bits (`tests/math/check_accuracy.py`), so
  its last digit can differ from a JVM's, whose `Math` may use the
  processor's instructions: `(Math/exp 1)` is `2.7182818284590455`, Java's
  `StrictMath.exp(1)`, where a JVM's `Math` gives `2.718281828459045`.
  What Java specifies exactly is Java's: signed zeros, NaN and infinities,
  `round` (ties toward positive infinity), `rint`, `min` and `max` (`-0.0`
  below `0.0`, NaN if either is), `pow`'s special cases, `scalb` and
  `IEEEremainder`.
- Constructors of host classes are functions of `clorus.compat.jvm` too:
  `(java.io.StringWriter.)`, `(Object.)`, `(StringBuilder.)` call
  `clorus.compat.jvm/new-StringWriter` and so on.
- `StringBuilder`: `append`, `insert`, `delete`, `deleteCharAt`, `replace`,
  `reverse`, `setCharAt`, `setLength`, `charAt`, `indexOf`, `substring`,
  `length` and `toString`, changing it in place, with positions in
  characters (`tests/language/test-string-builder.clrs`).
- `Class`'s methods on classes: `getName`, `getSimpleName`, `isArray`,
  `isInterface`, `isInstance`. Array classes are named as Clojure 1.12
  writes them, `String/1` and `long/2`, with Clorus's class names.
- `proxy` of a host class or interface, whose methods see the instance
  as `this`; a type, `reify` or `proxy` is an `instance?` of the host
  classes it declares, and its `toString` is what `str` gives. `*out*` and
  `*err*` may be bound to a `proxy` of `Writer`.
- Structmaps (`defstruct`, `struct`, `struct-map`, `accessor`) are array
  maps holding the basis keys first. Unlike Clojure's, dissoc of a basis
  key removes it instead of throwing.

## Excluded: JVM-only

These name Java classes, JVM compilation or JVM-specific machinery, and
have no meaning in a native language. Typed arrays are *not* excluded:
they are listed above, backed by native buffers.

- **Java classes, interop and proxies:** `->ArrayChunk` `->Eduction` `->Vec` `->VecNode` `->VecSeq` `-cache-protocol-fn` `-reset-methods` `..` `EMPTY-NODE` `add-classpath` `bean` `construct-proxy` `enumeration-seq` `gen-class` `gen-interface` `get-proxy-class` `init-proxy` `iterator-seq` `method-sig` `munge` `namespace-munge` `primitives-classnames` `print-ctor` `proxy-call-with-super` `proxy-mappings` `proxy-name` `proxy-super` `resultset-seq` `StackTraceElement->vec` `update-proxy` `PrintWriter-on` `find-protocol-impl` `find-protocol-method`
- **JVM compilation and class loading:** `*allow-unresolved-vars*` `*compile-files*` `*compile-path*` `*compiler-options*` `*fn-loader*` `*source-path*` `*use-context-classloader*` `*verbose-defrecords*` `compile` `with-loading-context` `load-reader`
- **Java streams and executors:** `stream-into!` `stream-reduce!` `stream-seq!` `stream-transduce!` `set-agent-send-executor!` `set-agent-send-off-executor!` `send-via`
- **Java's BigInteger:** `biginteger` (Clorus's big integers are Clojure's BigInts, `1N`)

## Known defects in present vars

- References (atoms, refs, agents, vars) have Clojure's watches,
  validators and metadata, and transactions and agents behave as
  Clojure's (`tests/language/test-state-concurrency.clrs`). A ref keeps no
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

- Numbers are Clojure's longs, doubles, BigInts (`1N`), ratios (`1/2`)
  and BigDecimals (`1.5M`), with Clojure's result kinds and promotion
  (`tests/language/test-numbers-exact.clrs`). BigDecimals are Java's: their
  scales, text, exact division, `with-precision` rounding, `MathContext`
  and `RoundingMode`, and the methods Clojure code calls
  (`tests/language/test-bigdecimal.clrs`); their class is named
  `BigDecimal`. There is no `Integer` or `Float`: an `int` is a long, and
  a `float` (`(float x)`, a `float-array` element) is the double the float
  widens to, exactly, so arithmetic on it gives Clojure's results
  (`(* (float 0.1) 3)` is 0.30000000447034836), but it prints as that
  double does (`0.10000000149011612` where Clojure prints a Float as
  `0.1`). There is no `BigInteger`: `numerator`, `denominator` and
  a BigDecimal's `.unscaledValue` give a long when it fits, else a BigInt,
  where Clojure's give a BigInteger (printed without `N`). Reading a ratio with a zero denominator (`1/0`)
  is a read error; Clojure's reader throws the ArithmeticException.
  `min` and `max` give NaN if any argument is NaN, as Clojure's do; like
  Clojure's on boxed numbers, they do not order `-0.0` below `0.0`
  (`(min -0.0 0.0)` is `0.0`), where Clojure's do when its compiler knows
  both arguments are doubles. `Math/min` and `Math/max` always do.
- `read-string`, `read` and `read+string` have no
  `{:read-cond :preserve}` (Clorus has no reader-conditional values to
  keep) and no `#=`; their platform feature is `:clorus`, not `:clj`.
  `read` and `read+string` take any Clorus reader, as Clojure's take a
  `PushbackReader`, and read more of it while a form is unfinished.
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
  `read-line`, `read`, `line-seq` and the `.readLine`, `.read` and
  `.close` methods; `clojure.java.io/reader` makes one of a file.
- `.method` calls (`(.write w s)`, `(. x m)`) call a method a type,
  record or reify defines, or the few host methods Clorus's own values
  have: a writer's `write`, `append`, `flush` and `close`, a reader's
  `readLine` and `read`, and `toString` and `equals` on any value.
- `uri?` is false for every value: Clorus has no URI type.
- `vector-of` makes Clojure's typed vector (class `clojure.core.Vec`):
  its elements are cast as they are added, with Clojure's errors, and it
  equals and hashes as a vector of the same elements. Each element is
  still a boxed value, so it saves no memory yet, and a `:float` or
  `:int` element is a double or a long (Clorus has no `Float` or
  `Integer`). Typed arrays are the unboxed data path.
- A regex matcher (`re-matcher`, `re-groups`, `re-find` of a matcher)
  finds matches as Java's does, one after another; its `.start` and
  `.end` count characters, as Java's count UTF-16 units, so they differ
  only for characters outside the Basic Multilingual Plane.
- `tap>` hands values to the tap functions on a thread of their own, as
  Clojure's; a value queued when the queue of 1024 is full is dropped
  (`tap>` returns false).
- `(def x)` and `declare` make a var with no value, as Clojure's: it
  reads as an unbound object, and calling it throws "Attempting to call
  unbound fn". `unquote` and `unquote-splicing` are such vars.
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
  nothing until `refer-clojure`). `import` and the `ns` clause `:import`
  import a class by its simple name as Clojure's do (a record or type
  into its own namespace, as `defrecord` does), and `ns-imports` lists
  them with `java.lang`'s.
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
  catches it (`clorus.error/kind` returns it; see docs/design/ERRORS.md).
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
