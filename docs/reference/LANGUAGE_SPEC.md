# The Clorus language

Clorus is Clojure. Its language is Clojure 1.12's: the reader, special
forms, macros, data structures, sequences, polymorphism and concurrency are
Clojure's and behave as Clojure's do, so [clojure.org](https://clojure.org/reference)
is its reference too. This page says what is particular to Clorus: where a
Clojure program meets the host it runs on, and where Clorus differs from
Clojure because that host is not the JVM.

Each var's state, and every difference in a var's behaviour, is in
[`CORE_COVERAGE.md`](../CORE_COVERAGE.md).

## Programs and engines

A program is compiled to native code by LLVM, one of two ways, with the
same results:

- **The JIT** (`clorus run`, the REPL) compiles each top-level form and runs
  it before compiling the next, as Clojure loads a file: a macro defined
  above is usable below, and `eval` compiles code at run time.
- **Ahead of time** (`clorus build`, `clorus run --aot`) builds a
  standalone executable. Its macros run while it is built; it has no
  compiler at run time, so `eval` raises an `:unsupported` error saying
  so.

A program's entry is its namespace's `-main`, called with the command-line
arguments as strings.

## Source files and namespaces

- Source files end in `.clrs` (`.clr` is read too). A namespace's file is
  at the path its name gives under a source directory: `my-app.core` is
  `src/my_app/core.clrs`. A file must declare the namespace its path names,
  or requiring it is an error naming both.
- `ns` takes Clojure's clauses: `:require` (`:as`, `:refer`, `:refer :all`,
  `:rename`), `:use`, `:import`, `:refer-clojure` and `:load`. `:gen-class`
  is accepted and has no effect, as in Clojure when no Java class is being
  generated. `:rust` imports a Rust crate (see [Rust](#rust)). Its
  docstring and attribute map are the namespace's metadata.
- `require` is a function, as Clojure's. A top-level `(require '...)` of
  quoted specs is done as the program is compiled, so the code after it
  can use its aliases; any other (in a function, or of a computed name)
  loads its libs when it runs, which needs the compiler, as `eval` does.
- A def of a name the namespace refers from another one, `clojure.core`'s
  included, makes it the namespace's own var, as in Clojure: `(defn inc
  ...)` is what `inc` calls and names from then on, and
  `clojure.core/inc` is core's. The def warns, unless the namespace left
  the name out with `(:refer-clojure :exclude [inc])`.
- Clojure's namespaces keep their names: `clojure.core`, `clojure.string`,
  `clojure.set`, `clojure.walk`, `clojure.edn`, `clojure.math`,
  `clojure.test`, `clojure.template`, `clojure.data`, `clojure.pprint`,
  `clojure.java.io` and `clojure.core.async`. Each also answers to its
  `clorus.*` name (`clorus.string` is `clojure.string`); Clorus prints the
  Clojure name, as Clojure does.
- What only Clorus has is under `clorus.*`: `clorus.net` (TCP sockets),
  `clorus.http` (a concurrent, Ring-style HTTP server) and `clorus.error`
  (an error's kind, as a keyword).
- The reader's platform feature is `:clorus`: `#?(:clorus a :clj b)` reads
  `a`, and `:default` applies when `:clorus` is absent. Reader conditionals
  are allowed in every source file.

## Numbers

As Clojure's: integers are 64-bit longs, `+`, `-`, `*`, `inc` and `dec`
throw `ArithmeticException` on overflow, `+'` and the other quoted
operators promote to BigInt (`1N`), `unchecked-add` and its kin wrap, `/`
of integers gives a ratio (`1/3`), and `1.5M` is a BigDecimal, with
`with-precision`. Floating-point numbers are doubles.

A `^long` or `^double` hint on a parameter or a `let` binding, and a return
hint on the argument vector, compile that code to unboxed machine
arithmetic, as in Clojure. Typed arrays (`long-array`, `double-array` and
the rest, `aget`, `aset`, `areduce`, `amap`) hold unboxed values. On
unboxed longs and doubles, the bit operations, `quot`, `rem`, `mod`,
`min`, `max`, `even?`, `odd?`, `Math`'s functions and `clojure.math`'s
compile inline, with Clojure's results at the edges:
- `(quot Long/MIN_VALUE -1)` is `Long/MIN_VALUE`, and dividing by zero
  throws.
- A shift count uses its low six bits.
- `min` and `max` of unboxed doubles are `Math/min` and `Math/max`, pair by
  pair (NaN if either is, -0.0 below 0.0). Boxed, they compare, as
  Clojure's do.

An array index is converted as `(int i)` converts it, as Clojure's `aget`
and `aset` do: a long beyond int's range throws an `ArithmeticException`
and a double beyond it an `IllegalArgumentException`, never reaching
another element. A counted loop over arrays (`dotimes`, `areduce`, `amap`,
or a `loop` stepping a long counter by one up to a bound) checks its
indexes' range once, before it runs, where each index is the counter plus
values the loop doesn't change: when every index is in bounds, the loop
runs without checking each access. When one isn't, it runs checking each,
so it fails where it always did, after the same effects. One difference
from Clojure: a local a closure captures is boxed, so a `double` index
read inside a closure is converted as a boxed one is, through `long`.

Arrays of `int`s and `float`s (`int-array`, `float-array`, `^ints`,
`^floats`) are read and written in place, as arrays of longs and doubles
are, and their elements are 32 bits: an `int` read is a long, a `float`
read is the double it widens to exactly, as Java's arithmetic widens it.
A long stored into an `int` array must fit (Clojure's "integer overflow"
otherwise), and a double stored into a `float` array is rounded to the
nearest float, which `aset` returns. As in Clojure, `aset` stores only a
double into a `double` or `float` array and only an integer into an
integral one; anything else throws an `IllegalArgumentException`, hinted
or not. `aset-double`, `aset-float` and `(double x)` convert an integer
first. `(float x)` and `(unchecked-float x)`
round the same way, so a float is the same value however it was made,
and the same value a Rust `f32` is.

`(set! *unchecked-math* :warn-on-boxed)` makes the rest of its file's
arithmetic unchecked and reports, as it is compiled, each math call on a
boxed number, where Clojure reports one: the same calls (`+`, `<`, `inc`,
`zero?`, `quot`, `bit-and` and the rest that take only numbers; not `=`,
`mod` or `compare`), on stderr, as `Boxed math warning, src/main.clrs:6:17
- call: (+ boxed boxed).`, naming each argument's kind (`long`, `double`
or `boxed`) where Clojure names the Java method. `clorus run` reports them
as it loads the file, and `clorus build` as it does.

Loops are vectorized (several elements per instruction) where that keeps
their meaning, in `clorus run` as in a built program. An array a function
makes and only indexes (`aget`, `aset`, `alength`) is read and written
plainly, and its loops can vectorize. Any other array is read and written
atomically, since another thread may reach it, and its loops don't
vectorize. `^{:simd true :reassoc true}` on a `dotimes` or `areduce` lets
its loop's floating-point `+ - *` be regrouped and nothing else, so a sum
can be added in several lanes at once. That can change the result's last
bits, and with them the result on another machine (a built program
targets a generic CPU, `clorus run` this one). `^:simd` alone keeps their
order, so it changes nothing yet.

A `(def ^:const name value)` whose value is a literal, or arithmetic on
literals and other constants, is compiled into the code that reads it, as
Clojure inlines constants. Redefining the var later doesn't change code
already compiled.

## The host

Clojure's interop with Java is, in Clorus, interop with the parts of Java
Clojure programs use every day, implemented natively, and with Rust.

- **Classes.** `class`, `instance?`, `catch`, `extend-type` and protocols
  see a class hierarchy shaped like Java's for Clojure's types (`Long`,
  `Double`, `String`, `Keyword`, `PersistentVector`, the collection
  interfaces) and for exceptions. Class names are Clorus's own, without
  Java's packages: `(class 1)` is `Long`, an exception is an
  `ArithmeticException`. `java.lang`'s classes resolve everywhere, others
  once imported, as in Clojure.
- **Methods and statics.** The methods of `String`, `Character`, `Math`,
  `Long`, `Integer`, `Double`, `Boolean`, `System`, `Thread`, `StringBuilder`,
  `File`, readers, writers and regex matchers that Clojure code commonly
  calls (`.indexOf`, `Math/abs`, `System/getenv`, `Long/parseLong`, ...).
  `Class/method` is a function value, as Clojure 1.12's method values are.
  A static Clorus does not have is a compile error naming it; an instance
  method it does not have is an `IllegalArgumentException` when called, as
  a reflective call is in Clojure.
- **Not available:** arbitrary Java classes, reflection and `gen-class`.
  The full list of what is excluded, with the reason for each, is in
  `CORE_COVERAGE.md`.
- **Regex** is Java's syntax and semantics (look-around, `\Q...\E`,
  `split` and replacement rules), with positions counted in characters,
  not UTF-16 units: they differ only past the Basic Multilingual Plane.

## Errors

An exception is a value of a class: `ex-info` gives an `ExceptionInfo`,
the runtime throws `ArithmeticException`, `ClassCastException`,
`IllegalArgumentException`, `IndexOutOfBoundsException` and the rest, as
Clojure does in the same cases; `ex-message`, `ex-data`, `ex-cause` and
`Throwable->map` work on all of them. Deep recursion throws a catchable
`StackOverflowError`.

Messages are Clorus's own, written for Clorus programs: they never name
Java classes or JVM internals. A compile error points at the innermost form
it is about, with the source line underlined; an uncaught exception prints
its message, the place it was thrown, and the calls that led there in the
program's own functions.

## Concurrency

Atoms, refs with STM (`dosync`, `alter`, `commute`, `ensure`), agents,
futures, promises, `pmap`, `locking` and dynamic `binding` are Clojure's.
`clojure.core.async` is core.async's API: channels with buffers and
transducers, `go`, `go-loop`, `thread`, `alts!`, `alt!`, `timeout`,
`pipeline`, `mult`, `pub` and `mix`. A `go` block is compiled to a native
state machine that parks at `<!`, `>!` and `alts!` without holding a
thread; one of those outside a `go` block is a compile error, rather than
an error when it runs.

Values are reference counted, not garbage collected: memory is freed as
soon as the last reference goes, and a cycle of references is never freed.
Clojure's values cannot form cycles; a cycle can only be built through
mutable references (an atom holding itself).

## Rust

A Rust crate is a dependency in `Clorus.toml` and is imported with `ns`'s
`:rust` clause: `(ns app (:rust [libm :as m]))`, then `(m/sin 0.0)`. Its
functions and methods are called as Clorus functions, a Rust `Err` is
thrown as a `RuntimeException` with its message, and a `.clri` file declares
the crate's interface, as an `.mli` does an OCaml module's. See
[`RUST_INTEROP.md`](../RUST_INTEROP.md).
