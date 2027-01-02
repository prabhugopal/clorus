# The `clorus` command

`clorus` creates, runs, tests and builds Clorus projects. Every command
works in the directory of a project's `Clorus.toml`.

| Command | What it does |
|---|---|
| `clorus new NAME` | Create a project |
| `clorus run [ARGS...]` | Run the project's `-main`, compiled by the JIT |
| `clorus run --aot [ARGS...]` | Build a native executable and run it |
| `clorus build` | Build a native executable into `target/` |
| `clorus test [NS...]` | Run the project's `clojure.test` tests |
| `clorus repl` | Start a REPL with the project's sources (`--gui` for code that opens windows) |
| `clorus check` | Load the project, reporting any error, without running it |
| `clorus clean` | Remove `target/` |
| `clorus pack` | Package a library as a `.clip` (its sources) |
| `clorus install PATH` | Install a `.clip` package |
| `clorus add CRATE [OPTIONS]` | Add a Rust crate to `[rust-dependencies]`, as `cargo add` does |
| `clorus remove CRATE...` | Remove Rust crates from `[rust-dependencies]` |
| `clorus interface CRATE` | Write a Rust crate's contract, `interfaces/CRATE.clri`, from what the program calls of it |
| `clorus cache stats` | Show what Clorus's cache holds, and the limit each part keeps to |
| `clorus cache prune` | Remove now what those limits would remove (`--dry-run` lists it) |
| `clorus version` | Print the version |

What a command is doing (`Compiling`, `Finished`, `Running`, ...) goes to
stderr, as Cargo's does, so stdout carries only the program's output:
`clorus run | jq .` reads what the program prints. `-q` (`--quiet`), before
or after the command, leaves out those lines; errors are always printed.

## A project

```
clorus new my-app
cd my-app
clorus run          # Hello, World!
clorus run Ada      # Hello, Ada!
clorus test         # Ran 1 tests containing 1 assertions.
```

`clorus new` lays a project out as Leiningen's `app` template does:

```
my-app/
├── Clorus.toml
├── src/my_app/core.clrs        (ns my-app.core), with -main
└── test/my_app/core_test.clrs  (ns my-app.core-test), clojure.test
```

A namespace's file is at the path its name gives, under a source directory:
`my-app.core` is `src/my_app/core.clrs` (`-` in a name is `_` in a path), as
in Clojure. Requiring a namespace whose file declares another is an error
that names both. Clorus source files end in `.clrs`; `.clr` is read too.

`clorus new --template rust-interop NAME` (or `--rust-interop`) adds a Rust
crate dependency, `libm`, and calls it; see `docs/RUST_INTEROP.md`.

## `Clorus.toml`

```toml
[package]
name = "my-app"            # required
version = "0.1.0"          # required
authors = ["..."]
description = "..."

[build]
entry = "src/my_app/core.clrs"   # the namespace whose -main runs
src = ["src"]                    # source directories (default: src)
test = ["test"]                  # test directories (default: test)

[dependencies]                   # Clorus libraries
shapes = { path = "../shapes" }

[rust-dependencies]              # Rust crates, as Cargo.toml writes them
uuid = { version = "1.8", features = ["v4"] }
mylib = { path = "rust/mylib" }
web = { git = "https://github.com/me/web", branch = "main" }

[link]
libraries = ["m"]                # system libraries, -l
frameworks = ["Metal"]           # macOS frameworks
```

- **Clorus dependencies** are directories or `.clip` packages (`path`),
  resolved transitively;
  a library's own Rust dependencies come with it. Git and registry
  dependencies are not supported yet: one gives an error that says so.
- **Rust dependencies** are Cargo dependency specs, passed to Cargo as they
  are (`version`, `path`, `git`, `features`, `default-features`, `package`,
  ...), plus Clorus's own `interface` key. See `docs/RUST_INTEROP.md`.
- **A library** has no `entry`; its namespaces are what other projects
  require. A project whose `entry` is `src/lib.clrs` (or `lib.clrs`) is a
  library too.
- **Workspaces:** a root `Clorus.toml` with `[workspace]`, `members = ["libs/*",
  "app"]` and an optional `exclude`, builds, cleans or packs every member
  with `--workspace`. Members can share dependencies declared in the root's
  `[workspace.dependencies]` with `name = { workspace = true }`.

## `clorus run`

```
clorus run [--aot | --repl] [-v] [ENTRY.clrs] [ARGS...] [-- ARGS...]
```

Runs the entry namespace's top-level forms, then its `-main` with the
arguments as strings, as `clojure -M -m` does; with no arguments `-main`
gets none. The program's exit status is the run's: `(System/exit 3)` exits
with 3, and an uncaught exception prints its error and trace and exits
with 1.

- **The JIT** (default) compiles the program in this process. Compiled code
  is cached, so a second run starts in about half a second.
- **`--aot`** builds the native executable `clorus build` makes and runs
  it. Both engines run the same programs with the same results; the test
  suite runs every test on both.
- **`ENTRY.clrs`**, a first argument naming a source file, runs that file
  instead of the manifest's entry.
- **Flags for the program:** arguments after the first plain one pass
  through as they are (`clorus run serve --port 80`); anything after `--`
  does (`clorus run -- --port 80`). An unknown flag before them is an
  error, so a mistyped flag never silently becomes an argument.
- **`--repl`** attaches a REPL to the running program, in the entry
  namespace. `-main` runs as the REPL's first input, on the main thread
  with the platform's event loop, as [`clorus repl --gui`](#clorus-repl---gui)
  evaluates: the prompt comes back when `-main` returns, or while it runs
  an app's event loop, so you can look at the program's state and
  redefine its functions while it runs. Needs the JIT (a built executable
  has no compiler to evaluate new forms), so not with `--aot`; macOS only
  so far.
- **`-v`, `--verbose`** prints what the run does: the Rust libraries it
  loads and the entry point it calls.

## `clorus build`

```
clorus build [--workspace] [-v]
```

Builds `target/NAME`, a native executable that needs neither the JVM nor
Clorus to run. It is compiled with LLVM's full optimizations. Each source
file's machine code is cached: a rebuild regenerates only the files that
changed, so a warm build of a small program takes about a second. A
library builds to nothing: building it checks that it compiles.

## `clorus test`

```
clorus test [NAMESPACE...]
```

Loads every namespace under the test directories whose name ends in
`-test`, or the ones given, and runs their tests with `clojure.test`'s
`run-tests`, printing its report. It exits with 1 when any test fails or
errs.

## `clorus repl`

Starts a REPL with the project's sources on the path. In a project it
first loads the entry file and starts in its namespace, with the aliases,
refers and Rust imports of its `ns` form (as `in-ns` back into a namespace
gives); elsewhere it starts in `user`. `(require '[my-app.core :as core])`
loads a namespace, and redefining a function takes effect at once, callers
included.

| Input | |
|---|---|
| `:help` | the REPL's help |
| `:quit`, `:q`, Ctrl-D | leave |
| Tab | complete a name |
| Up, Down | walk the history, kept in `~/.clorus_history` |
| Ctrl-C | drop the form being typed |

A form may span several lines; the REPL reads until it is complete.

### `clorus repl --gui`

For code that opens windows. A GUI toolkit's event loop runs on the main
thread (macOS requires it) and does not return until the app quits, so in
the plain REPL a call like gpui's `run` would stop the REPL. With `--gui`
the main thread runs the platform's event loop and evaluates every input
there, exactly where a compiled program would run the same code, while
the terminal is read on another thread:

- an input is evaluated as soon as it arrives, also while a toolkit's
  event loop runs inside an earlier input;
- the prompt comes back whenever the main thread goes back to waiting for
  events: right after an ordinary input, and, after one that starts an
  app, as soon as its window is up, so the next input can change it;
- an input's result is printed when it returns, which for a call that
  runs an app is when the app quits;
- while an input is being evaluated its windows are not redrawn, as on any
  GUI program's main thread: put long work in a `future`;
- `:quit` while an app runs ends the process, as leaving a Clojure REPL
  does.

macOS only so far: on other platforms `--gui` says so and exits.

## `clorus check`

Loads the project as `run` does, compiling its namespaces and running its
macros, and reports the first error with its place, without running
`-main`.

## `clorus pack`, `clorus install`

`clorus pack` checks that a library compiles, then writes
`NAME-VERSION.clip`: a ZIP of its `Clorus.toml`, its sources, its README
and license, and any Rust crates inside it. A `.clip` holds no machine
code: the program that uses it compiles it, with that program's compiler.
`--workspace` packs every library member into `dist/` (or `--output DIR`).

`clorus install PATH.clip` copies a package into `~/.clorus/packages`, or
into the project's `libs/` with `--local`. A project depends on a `.clip` as
on a directory, `{ path = ".../NAME-VERSION.clip" }`; it is unpacked under
`target/`. See `docs/guides/PACKAGES.md`.

## `clorus add`, `clorus remove`

`clorus add` takes what `cargo add` takes, for one crate, and Cargo does
the work: it picks the version, checks the features and writes the spec,
which Clorus copies into `[rust-dependencies]`, keeping the file's comments
and formatting. Adding a crate the project has merges into its spec, as
`cargo add` does, and keeps its `interface` key.

```bash
clorus add uuid --features v4
clorus add tokio --features full
clorus add mylib --path native/mylib
clorus add web --git https://github.com/me/web --branch main
clorus add uuid@1.10 --no-default-features
clorus remove serde_json
```

## `clorus interface`

`clorus interface CRATE` writes `interfaces/CRATE.clri`, the crate's
contract (see `docs/RUST_INTEROP.md`), from what the program called of it
when it last ran: each function, typed as `rustc` says, and the methods
called on each of its types. It sets `interface = true` on the dependency,
and leaves an existing contract alone.

## `clorus cache`

Clorus caches what it compiles, in the directory `CLORUS_CACHE_DIR` names
(see Environment). Each part keeps itself to a limit as it is used, so
the cache never needs cleaning:

| Part | Holds | Limit |
|---|---|---|
| `stdlib-*.bin` | The standard library as the compiler loaded it, one entry for each compiler build | The least recently used removed past 64 MiB, to 32 MiB |
| `objects/` | The machine code the JIT compiled | The least recently used removed past 512 MiB, to 256 MiB |
| `aot/` | The object files `build` and `run --aot` compiled | The least recently used removed past 1 GiB, to 512 MiB |
| `rust-build/` | The Rust crates projects depend on, compiled by Cargo once for every project | A new generation past 8 GiB; an older one removed 24 hours after a build last used it |

`clorus cache stats` shows what each part holds, and each `rust-build`
generation with its size and when a build last used it. `clorus cache
prune` removes now what those limits would remove the next time a part is
used, and nothing else; `--dry-run` lists it and removes nothing. A Rust
generation it removes is compiled again when a project next needs its
crates.

```bash
clorus cache stats
clorus cache prune --dry-run
```

## Environment

| Variable | |
|---|---|
| `CLORUS_HOME` | Another installation (`lib/` and `stdlib/`) to use when the one `clorus` belongs to lacks them. Not needed normally: an installed `clorus`, or one in a build tree, finds its own. |
| `CLORUS_STDLIB` | A standard library directory to use instead of the installation's. |
| `CLORUS_RUNTIME_LIB` | The runtime archive `build` links, instead of the installation's. |
| `CLORUS_CACHE_DIR` | Where compiled code is cached (default: the system cache directory: `~/Library/Caches/clorus` on macOS, `~/.cache/clorus` on Linux), and where Cargo compiles the crates Rust interop depends on, once for every project (`rust-build`). Each cache trims itself. |
| `CLORUS_TARGET_DIR` | Where `build` writes (default `target/`). |
| `CLORUS_ENTRY_FILE` | Run or build this file instead of the manifest's entry. |
| `CLORUS_TIMING` | Print how long each phase of a build took. |
| `CLORUS_CHECK_OBJECT_KEYS` | Check every cache key recorded for the standard library's machine code against the one its IR gives, and report any that differ; and report whether the standard library was restored from its snapshot. Slower; for testing the compiler. |

## Installing

From a checkout:

```
scripts/install/install.sh          # into ~/.clorus, then add ~/.clorus/bin to PATH
```

It builds the compiler and runtime library together, replaces the
previous installation (kept in `~/.clorus/.previous`), and checks the
result by running a program with the JIT and building one ahead of time.
See `BUILD.md`.
