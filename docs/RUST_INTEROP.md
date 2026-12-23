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

This is the language M1–M3 deliver; `clorus add` works today.

```bash
clorus add uuid --features v4
clorus add serde_json
```

```clojure
(ns demo
  (:rust [uuid::Uuid :as Uuid]
         [serde_json :as json]
         [std::collections::HashMap :as HashMap]))

(def id (Uuid/new_v4))
(str id)                          ;=> "67e55044-10b1-426f-9247-bb680e5fe0c8"
(= id (Uuid/parse_str (str id)))  ;=> true

(rust/try (json/from_str :types [json/Value] "{\"a\": 1}"))

(rust/with [m (HashMap/new :types [String i64])]
  (rust/with-mut [b m] (.insert b "apple" 100)))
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
| **M1** Calls | `(:rust [path :as alias])` imports; adapters generated for function and associated-function calls; fully qualified `rust/std::...` paths; the bridge built before compiling and linked into AOT executables; the old wrapper path removed | Next |
| **M2** Handles and methods | `.method` calls, rustc probes for untyped receivers, `:types` generics, `rust/with`/`rust/with-mut` borrowing, `rust/as` and `rust/into`, operators through traits, the trait table above | |
| **M3** Results and contracts | `rust/try`, `.clri` as the optional contract, macros inside adapters, inline Rust | |
| After M3 | Closures passed to Rust (iterators, `sort_by`, callbacks); then Clorus types implementing Rust traits, and async | |

## Building against the API source

All of Clorus's knowledge of a crate's API goes through one interface. Its
first source is the crate's own source and `rustc` probes, on the stable
toolchain. A source reading rustdoc's JSON (nightly today) can be added
beside it, for REPL completion and "did you mean" errors, without changing
adapters or the compiler.

## The older wrapper path

Until M1 replaces it, `(use rust.<crate>)` and `(:rust [<crate> :as x])`
call a crate's free functions with C-compatible signatures through a
wrapper crate per dependency in `target/rust-ffi/`. Its guides:
`docs/guide/RUST_FFI_GUIDE.md`, `docs/guides/RUST_FFI_QUICKREF.md`,
`docs/guides/FFI_TROUBLESHOOTING.md`, `docs/guides/FFI_MIGRATION_GUIDE.md`
and `docs/features/ffi.md`. They go when the path does.
