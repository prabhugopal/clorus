# Getting started

From nothing to a project that runs, is tested, builds to an executable
and calls a Rust crate. Every command here is described in full in
[the `clorus` command](CLI_REFERENCE.md).

## Install

You need Rust ([rustup](https://rustup.rs)) and LLVM 18. On macOS:

```bash
brew install llvm@18
export LLVM_SYS_181_PREFIX=$(brew --prefix llvm@18)
```

Then build and install Clorus:

```bash
git clone https://github.com/prabhugopal/clorus.git
cd clorus
scripts/install/install.sh          # builds, installs into ~/.clorus, checks the install
export PATH="$HOME/.clorus/bin:$PATH"
```

## A first project

```bash
clorus new my-app
cd my-app
```

That makes a project laid out as a Leiningen app:

```
my-app/
  Clorus.toml                    the project: name, version, entry file, dependencies
  src/my_app/core.clrs           (ns my-app.core), with its -main
  test/my_app/core_test.clrs     its clojure.test tests
```

`src/my_app/core.clrs` is plain Clojure:

```clojure
(ns my-app.core)

(defn greeting
  "A greeting for `who`."
  [who]
  (str "Hello, " who "!"))

(defn -main [& args]
  (println (greeting (or (first args) "World"))))
```

## Run it

```bash
clorus run            # Hello, World!
clorus run Clorus     # Hello, Clorus!: arguments go to -main
```

`clorus run` compiles the program in the process, with a JIT, and caches
what it compiled, so the next run starts in about half a second.

## Test it

```bash
clorus test           # Ran 1 tests containing 1 assertions.
```

It runs every namespace under `test/` whose name ends in `-test`, with
`clojure.test`, as `lein test` does.

## Build an executable

```bash
clorus build          # target/my-app
./target/my-app       # Hello, World!
```

The executable is native code, compiled ahead of time. It needs nothing
installed to run: no JVM, no Clorus, no Rust.

## The REPL

```bash
clorus repl
```

It loads the project and starts in its entry namespace, with its aliases
and imports, so `(greeting "REPL")` works at once.

As in Clojure's REPL, `clojure.repl`'s tools are there too:

```clojure
(doc map)              ; a var's parameter lists and docstring
(source greeting)      ; the form that defined it, as written
(dir clojure.string)   ; the public names of a namespace
(apropos "index")      ; names that contain "index", in every namespace
(find-doc "lazy")      ; docstrings that match
```

For a program with windows, `clorus repl --gui` runs the platform's event
loop while you type, and `clorus run --repl` starts the program with a REPL
attached to it, to look at its state and redefine functions as it runs (see
the CLI reference's [`clorus repl --gui`](CLI_REFERENCE.md#clorus-repl---gui)
and [`clorus run`](CLI_REFERENCE.md#clorus-run)).

## Call a Rust crate

Rust crates are Clorus's host library, as Java's are Clojure's. Add one
as with Cargo, and import it in `ns`:

```bash
clorus add uuid --features v4
```

```clojure
(ns my-app.core
  (:rust [uuid::Uuid]))

(defn -main [& _]
  (println (str (Uuid/new-v4))))
```

Calling Rust needs Cargo and rustc; an executable built with
`clorus build` still runs without them. Everything about it, from methods
and generics to traits, async functions and inline Rust, is in
[Rust interop](../RUST_INTEROP.md).

## Next

- [The Clorus language](../reference/LANGUAGE_SPEC.md): Clojure as Clorus
  implements it, and where it differs without the JVM.
- [Dependencies and packages](PACKAGES.md): Clorus libraries and Rust crates.
- [The examples](../../examples/README.md): projects to run and read.
