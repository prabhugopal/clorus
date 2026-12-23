# Rust interop

How Clorus programs use Rust crates: the design, the rules it keeps, and
where each part of it stands. This is the one document for Rust interop;
the guides listed at the end describe the older wrapper path, which still
runs until the bridge below replaces it.

## The rule: Rust values are Clojure values

Using a Rust crate should feel like using Clojure, not like writing Rust in
parentheses. So:

- **Data converts at the boundary.** A Rust number is a Clojure number, a
  `String` a string, a `Vec` a vector, a `HashMap` a map, a tuple a vector,
  `None` is nil. A function that takes a `&str` takes a Clorus string; one
  that takes a `Vec<i64>` takes a vector, list or set of integers.
- **Errors are exceptions.** An `Err` is an exception thrown, saying the
  error; so is a panic. Neither ever unwinds into Clorus.
- **Other Rust values are handles,** and Clojure's own functions work on
  them through the Rust traits that mean the same thing:

  | Clojure        | Rust trait          |
  |----------------|---------------------|
  | `str`          | `Display`           |
  | `pr`           | `Debug`             |
  | `=`            | `PartialEq`         |
  | `hash`         | `Hash`              |
  | `compare`      | `PartialOrd`        |
  | `count`        | `len()`             |
  | `seq`, `map`, `reduce` | `IntoIterator` |
  | `+`, `*`, ...  | `Add`, `Mul`, ...   |
  | `get`          | `Index`             |

  A handle is dropped, running its `Drop`, when Clorus releases it.
- **Rust syntax only at the edges:** a crate path in `(:rust [...])`,
  generic arguments in `:types`, and borrowing in `rust/with`. Calls are
  Clojure calls: `(Uuid/new_v4)`, `(.to_string id)`.
- **Inline Rust is an escape hatch,** for what has no Clojure spelling, not
  the way crates are used.

## What it looks like

This works today (M0 and M1):

```bash
clorus add uuid --features v4
```

```clojure
(ns demo
  (:rust [uuid::Uuid]                 ; goes by its last segment: Uuid
         [mylib :as m]))              ; a crate, by an alias

(def id (Uuid/new-v4))                ; uuid::Uuid::new_v4()
(str id)                              ;=> "67e55044-10b1-426f-9247-bb680e5fe0c8"
(= id (Uuid/parse-str (str id)))      ;=> true
(Uuid/parse-str "nope")               ; raises: invalid character: found `n` at 0
(m/sum [1 2 3])                       ; a vector passed as a Vec<i64>
(rust/std::env::var "HOME")           ; any path, without an import
(rust/std::cmp::max 3 9)              ; generic: settled by asking rustc
```

M2 and M3 add method calls, borrowing and explicit generics:

```clojure
(.to-string id)
(rust/with [m (HashMap/new :types [String i64])]
  (rust/with-mut [b m] (.insert b "apple" 100)))
(rust/try (json/from-str "{\"a\": 1}"))
```

## How it works

```
Clorus.toml [rust-dependencies]          program: (Uuid/new_v4), (.to_string id)
            │                                        │
            ▼                                        ▼
   target/clorus-bridge/Cargo.toml          adapters, one per kind of call
            └──────────────┬─────────────────────────┘
                           ▼
          cargo build  (skipped when the cache key matches)
                           ▼
           libclorus_bridge_<key>.{dylib,so,a}
                           ▼
   JIT: loaded, handed the runtime's table    AOT: linked into the executable
```

### What it needs

Calling Rust needs Cargo and rustc, as rustup installs them; Clorus uses
the toolchain rustup picks for the project. Nothing else in Clorus needs
them, and an executable built with `clorus build` has its bridge linked in,
so it runs on a machine without Rust.

### Dependencies are Cargo's

`[rust-dependencies]` in `Clorus.toml` holds Cargo dependency specs exactly
as `Cargo.toml` writes them: a version string, or a table with `version`,
`path`, `git`, `branch`, `tag`, `rev`, `features`, `default-features`,
`package`. Clorus adds one key, `interface` (below), which Cargo never sees.

`clorus add` and `clorus remove` edit that table as `cargo add` and
`cargo remove` edit a `Cargo.toml`: they take the same arguments, and Cargo
does the work (picking the version, checking the features). The file's own
comments and formatting are kept.

```bash
clorus add uuid --features v4,serde
clorus add mylib --path native/mylib
clorus add web --git https://github.com/me/web --branch main
clorus remove serde_json
```

### One bridge library per project

Every call a program makes into Rust goes through an **adapter**: a small
Rust function Clorus generates for that kind of call. All of a program's
adapters live in one generated crate, `target/clorus-bridge`, whose
`Cargo.toml` names the project's Rust dependencies. Cargo resolves and
builds it like any crate and keeps its `Cargo.lock`, so dependency versions
stay what they resolved to until `cargo update`.

`rustc` is what decides how a call is made. An adapter is ordinary Rust
(`uuid::Uuid::parse_str(arg(s)?)`), so `rustc` resolves overloads, traits,
generics and method lookup, and rejects a call that cannot be made, with
its own error. Clorus never reimplements Rust's type rules. Where Clorus
needs to know something about a type it has not seen (whether a handle's
type has a method), it asks `rustc` with a small generated probe, and keeps
the answer.

### The boundary: `clorus-interop`

Adapters convert values only through the `clorus-interop` crate, and that
crate reaches the runtime only through a table of C functions (`Api`) the
runtime hands the bridge library when it loads it. No adapter knows how the
runtime lays out a value, so the runtime can change its representation
without breaking a compiled bridge. The table is versioned (`ABI_VERSION`):
a bridge built for another runtime is refused when it loads.

The conversions are two traits, `FromClorus` (a parameter's Rust type from
a Clorus value) and `IntoClorus` (a Clorus value from a returned Rust
value), implemented for numbers, `bool`, `char`, `&str`, `String`, `Vec`,
slices, arrays, `HashMap`, `BTreeMap`, `HashSet`, `BTreeSet`, tuples,
`Option` and `Result`. Integers too large for a long become BigInts, as
Clojure reads them; a number too large for the Rust parameter is an
`:illegal-argument` error, never a silent wrap.

A handle is a host object of the runtime, like a regex matcher or a file.
Its class is a `HandleClass`: the Rust type's name, its drop, and its
`Display`, `Debug`, `PartialEq`, `Hash` and `PartialOrd` where it has them.
So `str`, `pr`, `=`, `hash`, `compare` and `class` already treat a Rust
value as they treat any object.

Ownership: an adapter borrows its arguments and returns a value it owns, as
the runtime's own functions do. A handle's object is dropped by the class
that made it, in the library that made it.

### The cache

A bridge build's key is a hash of everything its library depends on: the
generated `Cargo.toml` and adapters, `Cargo.lock`, the sources of path
dependencies, the Rust compiler's version (`rustc -vV`) and the bridge ABI.
When the key matches the last build's, the library is used as it is and
Cargo is not run: an edit to a program that makes no new kind of Rust call
never waits for `rustc`.

Each build's library is kept under a name with its key. A REPL that has one
loaded loads the next beside it; a library is never unloaded while values
it made may be alive.

### Calls

A call `(Alias/name args...)`, where `Alias` is a `(:rust [...])` import,
calls the Rust item at the import's path followed by `name`; `rust/path`
calls any path without an import. A Clojure-style name is the Rust one with
`-` for `_` (`new-v4` is `new_v4`). An import goes by its path's last
segment unless `:as` names it. Associated functions and methods are called
by path, Rust's own way: `(Point/dist a b)` is `Point::dist(&a, &b)`.

Each kind of call (path and number of arguments) has one adapter. Its
arguments are converted to whatever types the Rust function takes, as
`rustc` infers them from its signature; a parameter `&T` is passed a
handle of a `T` by reference. What the function returns is unwrapped by
stages: an `Err` is raised as an exception saying its `Display`, `None` is
nil, and what they hold is converted (`IntoClorus`) when it has a Clojure
meaning, or else returned as a handle.

A parameter whose type is generic (`S: AsRef<str>`, `T: Ord`) cannot be
inferred. Clorus asks `rustc` which types it accepts, with one `cargo check`
over probes of the candidates for each kind of Clorus value: a string as
`&str` or `String`, an integer as `i64`, `u64`, `i32`, `u32` or `usize`, a
double as `f64` or `f32`, a boolean as `bool`. The adapter it then
generates passes each value as the first of its kind's types the function
accepts, and refuses any other kind of value with an error saying which
kinds the argument takes.

The adapters a project has called are kept in `target/clorus-bridge`
(`calls.json`, and `adapters.json` for the generic ones as probing settled
them), so the next run starts with the same bridge and finds it in the
cache. A call `rustc` rejects is a compile error at the call, in `rustc`'s
words:

```
error: src/main.clrs:11:20: geo::volume cannot be called with 1 argument: cannot find function `volume` in crate `geo`
```

A program built ahead of time links the bridge's static library and hands
it the runtime's table before its first form runs.

### `.clri` interface files (M3)

A `.clri` file is a crate's interface as Clorus sees it, as OCaml's `.mli`
is a module's: the functions, types and methods a program may use, with
the Clorus names they go by. It is optional. Without one, every public item
`rustc` accepts is usable; with one (`interface = "interfaces/x.clri"`),
only what it lists is, which makes it a contract a crate's users can review
and a place to rename items. `interface = true` asks Clorus to write one
from the crate's source.

### Threads

Clorus values cross threads, so a handle's Rust type must be `Send` and
`Sync`; today an adapter returning any other type does not compile. In M2 a
type that is only `Send` is held behind a lock, and a type that is neither
stays on the thread that made it, using it from another being an
`:illegal-state` error.

## Milestones

| Milestone | What it delivers | Status |
|---|---|---|
| **M0** Cargo-native dependencies | `[rust-dependencies]` as Cargo specs; `clorus add`/`remove`; the bridge crate, its cache and loader; `clorus-interop` and the runtime's table; handles as host objects | Done |
| **M1** Calls | `(:rust [path :as alias])` imports; adapters generated for function, associated-function and by-path method calls; fully qualified `rust/std::...` paths; `Result` and `Option` unwrapped; generic arguments settled by rustc probes; errors at the call; the bridge built as the program loads and linked into AOT executables | Done |
| **M2** Handles and methods | `.method` calls, rustc probes for untyped receivers, `:types` generics, `rust/with`/`rust/with-mut` borrowing (`&mut self`), `rust/as` and `rust/into`, operators through traits, the trait table above; then the older wrapper path removed | Next |
| **M3** Results and contracts | `rust/try`, `.clri` as the optional contract, macros inside adapters, inline Rust | |
| After M3 | Closures passed to Rust (iterators, `sort_by`, callbacks); then Clorus types implementing Rust traits, and async | |

## Building against the API source

All of Clorus's knowledge of a crate's API goes through one interface. Its
first source is the crate's own source and `rustc` probes, on the stable
toolchain. A source reading rustdoc's JSON (nightly today) can be added
beside it, for REPL completion and "did you mean" errors, without changing
adapters or the compiler.

## The older wrapper path

Until M2 replaces it, `(use rust.<crate>)` calls a crate's free functions
with C-compatible signatures, and `crate.Type/method` its methods taking
`&mut self` or raw pointers, through a wrapper crate per dependency in
`target/rust-ffi/`. Its guides:
`docs/guide/RUST_FFI_GUIDE.md`, `docs/guides/RUST_FFI_QUICKREF.md`,
`docs/guides/FFI_TROUBLESHOOTING.md`, `docs/guides/FFI_MIGRATION_GUIDE.md`
and `docs/features/ffi.md`. They go when the path does.
