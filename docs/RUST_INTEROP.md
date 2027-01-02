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
  that takes a `Vec<i64>` takes a vector, list, set or array of integers.
  A tuple of Rust values is a vector of handles, so `mpsc::channel`'s
  `(Sender, Receiver)` destructures as `[tx rx]`.
- **Bytes are byte arrays,** as Java's are to Clojure: a `&[u8]` or
  `Vec<u8>` takes `(.getBytes s)` or `(byte-array ...)`, each byte keeping
  its bits (Java's `-1` is Rust's `255`). A `&mut [u8]` (or `&mut [f64]`
  given a `double-array`, and so on for each primitive array) writes into
  the array it was given, as `InputStream.read(buf)` fills one:
  `@(.read-exact socket buf)` leaves the bytes read in `buf`, and
  `(String. buf)` is their text.
- **Arrays of numbers are slices,** for kernels: a `&[f32]` given a
  `float-array` (a `&[f64]` a `double-array`, and so on for each
  primitive array) takes its elements as they are, in one copy, not each
  converted, so a 1M-element dot product costs what Rust's does plus a
  copy. Given anything else (a vector, or an array of another type), each
  item is converted, as for a `Vec`.
- **Buffers are lent, not copied** (see [Buffers](#buffers)): a
  `(rust/buffer :float n)` passed to `&[f32]` or `&mut [f32]` is its own
  memory, borrowed for the call as Rust's rules say, so data kept in one
  pays for a copy in and a copy out, not one per call.
- **Errors are exceptions.** An `Err` is an exception thrown, saying the
  error; so is a panic. Neither ever unwinds into Clorus.
- **Other Rust values are handles,** and Clojure's own functions work on
  them through the Rust traits that mean the same thing:

  | Clojure        | Rust                |
  |----------------|---------------------|
  | `str`          | `Display`           |
  | `pr`           | `Debug`             |
  | `=`            | `PartialEq`         |
  | `hash`         | `Hash`              |
  | `compare`      | `PartialOrd`        |
  | `count`        | its `len()`         |
  | `seq`, `map`, `reduce`, ... | `IntoIterator` (of a copy), `Iterator` |
  | `+`, `-`, `*`, `/` | `Add`, `Sub`, `Mul`, `Div`; `(- x)` is `Neg` |
  | `get`          | its `get`           |

  A handle is dropped, running its `Drop`, when Clorus releases it.
- **Rust syntax only at the edges:** a crate path in `(:rust [...])` and
  generic arguments in `:types`. Calls are Clojure calls: `(Uuid/new-v4)`,
  `(.to-string id)`. Borrowing needs no syntax: it is checked as values are
  used, by Rust's rules (see Borrowing).
- **Inline Rust is an escape hatch** (`rust/defn`, see Inline Rust), for
  what has no Clojure spelling, not the way crates are used.

## What it looks like

This works today (M0, M1 and M2):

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
(.to-string id)                       ; a method, found on the value's type
(.as-hyphenated id)                   ; returns another Rust type: a handle
(BinaryHeap/new :types [i64])         ; generic arguments, given
(Point/from [5.0 6.0])                ; From: Point::from((5.0, 6.0))
(+ a b) (* a 2.0) (- a)               ; Add, Mul<f64>, Neg of a's type
(count heap) (seq heap) (get ps 1)    ; len, a copy's items, get
```

An `Err` is an exception, or with `rust/try` a value:

```clojure
(rust/try (Uuid/parse-str "nope"))     ; {:err e}, e the uuid::Error
(rust/try (Uuid/parse-str (str id)))   ; {:ok u}, u the Uuid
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
   JIT: libclorus_deps (the crates, once)     AOT: libclorus_bridge_<key>.a
        + libclorus_bridge_<key> (adapters)        (adapters and crates)
        loaded, handed the runtime's table         linked into the executable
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

A program run by the JIT (`clorus run`, the REPL) grows its bridge as it
meets new kinds of call, so the bridge is rebuilt and loaded again as it
runs. The project's crates are therefore a library of their own, built once
for its dependencies and loaded once per process, which each rebuilt bridge
library links: every crate is in the process once, with one copy of its
statics, its thread-locals and what it registers when it loads (a GUI
toolkit's Objective-C classes, a logger, tokio's runtime). A bridge library
is never unloaded. When what the crate library is built from changes while
a program runs (`clorus add`, an edit to a local crate's source, a new
Rust compiler or Clorus), the next rebuild is refused with "the Rust code
this program links changed since it started (...): restart it to use the
new", rather than loading a second copy of every crate. An executable built with `clorus build` links one
static library holding the adapters and the crates together.

The crate library keeps all of every crate's code, used or not, so it may
name a system library a crate leaves to whatever links it (gpui does this
for `io-surface`). Such a symbol is found when the library loads, from the
system libraries loaded with it, as a Linux shared library does by default;
the adapters and executables are linked strictly.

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

A primitive array reaches a bridge as its kind (`Kind::Array`), walked as
any collection, and through `Api::array_data` as its elements, laid out as
a Rust slice of them. A `&[T]` parameter given an array of `T`s is lent a
copy of them, its elements read as they are rather than each converted
(`FromClorus::array_layout` names the numbers laid out as an array's
elements; no other type can). A `&mut [T]` parameter is lent a copy of
them, which is written back to the array when the call ends. Never the
array's own elements: Rust assumes nothing changes what a `&[T]` lends
during the call and nothing else reaches what a `&mut [T]` does, which
Clorus cannot promise (a callback or another thread may `aset` the array;
one array may be two arguments), so a copy keeps every call sound. Each
element is an atomic cell in the runtime (compiled `aget`/`aset` are LLVM
`unordered` accesses, the runtime's and the bridge's copies relaxed ones),
so another thread writing the array while it is copied is a defined race,
as in Java: the copy holds each element's old value or its new one.

A buffer (`rust/buffer`) is a runtime host object holding its elements as
Rust lays out a slice of them, never moving, with Rust's borrow state: the
threads holding it shared, and the one holding it exclusively. Through
`Api::buffer_info` a bridge learns a value is one (its identity, elements,
length and element type), and a `&[T]` or `&mut [T]` parameter given one
borrows it (`Api::buffer_borrow`) and is lent its own elements. Each Rust
call (`clorus_interop::call`) keeps the borrows its arguments took and ends
them when it returns, fails or panics. Arguments are converted one by one,
so a call meeting a buffer another thread holds gives back the borrows it
has, then takes them all again in the buffers' order, waiting; the slices
already made are unused until the call runs, so this is sound, and two
calls never hold one buffer each while waiting for the other's.

A tuple of Rust values, which `IntoClorus` cannot convert whole, becomes a
vector of its items only in adapters of calls the bridge has seen return
one (it names the value's type a tuple, and marks the call), and in those
returning a value used during their call (a future awaited, items walked),
which are few. The conversion costs `rustc` six more to check, so it is not
in every adapter: a cold build of a large program would take a minute
longer.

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
stages: an `Err` is raised as an exception saying its `Display` (or its
`Debug`, for an error without one, such as pest's `Vec` of errors), `None`
is nil, and what they hold is converted (`IntoClorus`) when it has a Clojure
meaning, or else returned as a handle.

A path to a Rust constant is its value, as a Clojure var's name is:
`v/ORIGIN-X` is `vals::ORIGIN_X`, and `Point/UNIT` or gpui's
`FontWeight/BOLD` an associated constant, a handle keeping its type's
methods (`(.x Point/UNIT)`) when it has no Clojure meaning.

Not yet: a struct built from its fields, as Rust's `WindowOptions {
window_bounds: .., ..Default::default() }`. A type's functions build one
(`(WindowOptions/default)`), a type deriving serde's `Deserialize` is
built from a map (Serde, below), and for any other a function in the
project's own crate, or `rust/defn`, builds it.

A string passed where Rust takes a `&'static str` (gpui's `debug_bounds`,
an API keyed by literals) is interned: one copy of each distinct string
lives as long as the program, as Clojure keeps one of each keyword, so
what is kept grows with the strings passed, not with the calls.

A Rust function is also a value, as Clojure's `str/join` is: mapped,
applied, composed or held, a type's functions too.

```clojure
(mapv g/words ["a b" "c"])         ; [["a" "b"] ["c"]]
(map Point/new [1.0 2.0] [3.0 4.0])
(apply g/checked-div [7 2])
((comp count g/words) "x y z")
```

Its arity is the Rust function's, as `rustc` says it; a call with
another number of arguments is Clojure's arity error. A generic function
cannot be a value, since Clorus finds its argument types at a call: the
error says to wrap it, as `#(rust/geo::shout %)`.

A generic parameter given what another Rust call returned takes it as
the type that call returns, a handle included, even when `rustc`'s list
of the parameter's trait's types leaves the type out ("and 4 others"):
`(TcpStream/connect addr)`, `addr` bound to `(.local-addr listener)`,
passes the `SocketAddr` to `impl ToSocketAddrs`. The compiler tells the
bridge where such a value came from: the call itself as the argument, a
local bound to it, or it dereferenced (`@(TcpListener/bind ...)`). A
value whose source it cannot see, such as a function's parameter, is
passed as any value is; hint its type where it is a handle,
`(v/sides-of ^"vals::Zone" zone)`. A hint names any Rust type: one Clorus
converts to (`^"Vec<i64>"`), or a handle's, passed as a copy of its value
(or the value itself, when it cannot be copied). A call settled before
the call it is given the value of is settled again once that one is, as
methods settle after functions; one no way passes is an error once every
such call is settled.

### What an import calls: `:only` and `:rename`

A Rust import takes Clojure's `require` options for choosing names:

```clojure
(ns app
  (:rust [counters :as c
          :only [add greet checked-counter]
          :rename {checked-counter make-counter}]))

(c/make-counter 3)   ; counters::checked_counter(3)
(c/factorial 5)      ; error: c/factorial is not among the names its import's :only lists
```

`:only` lists the names callable through the alias, as the crate names
them; `:rename` gives a name the one the program calls it by, and the old
name is then no longer callable, as with Clojure's `:rename`. Both are
checked where the call is compiled. They choose what is called through
the import; methods, which belong to a value's type, are not restricted by
them.

### Advanced: a crate's contract (`.clri`)

For a crate a project wants to pin down beyond `:only` and `:rename`, a
`.clri` file is its contract, as OCaml's `.mli` is a module's. It is
optional: nothing needs one.

```clojure
;; interfaces/counters.clri
(interface counters
  (fn add [f64 f64] f64)                 ; types optional
  (fn greet [&str] String)
  (fn checked-counter :as make-counter)  ; called (c/make-counter ...)
  (type Counter
    (fn new [i64] Counter)
    (method bump)
    (method peek)))
```

```toml
[rust-dependencies]
counters = { path = "rust-lib", interface = true }   # interfaces/counters.clri
```

- **What a program may call.** A function, or a type's associated
  function, the contract does not list is an error where it is called
  (`counters::factorial is not in interfaces/counters.clri`); a method it
  does not list on its type is an error as it is called. A type of the
  crate with no `type` form has no methods a program may call.
- **Names.** `:as` gives a function the name the program calls it by; its
  Rust name is then not callable, and the error says what it is called.
- **Types, checked.** Stated types are named as in the crate (`Counter` is
  `counters::Counter`), and `rustc` checks them: a crate whose function no
  longer matches is an error at the call, naming the contract's line.
  Stated types also settle a generic function's arguments, with no
  probing. A method is listed by name alone.
- **Writing one.** `clorus interface counters` writes the contract from
  what the program called when it last ran, each function typed as
  `rustc` says, and sets `interface = true`; trim and rename from there.
  `interface = "path"` names a contract elsewhere.

### Errors as values: `rust/try`

The exception an `Err` raises holds the error itself in its data, under
`:rust/error`, converted as any value the call could return: a `String`
error is a string, an `std::io::Error` a handle printing as its `Display`.
`(rust/try (f args...))` gives the call's `Result` as data instead,
`{:ok value}` or `{:err error}`, to destructure:

```clojure
(let [{:keys [ok err]} (rust/try (rust/std::fs::read-to-string path))]
  (if err (str "cannot read: " err) ok))
```

Its arguments are evaluated before the call, and their errors, like any
error that is not an `Err` a Rust call returned, are thrown as ever.
`rust/try` is a macro of the `rust` namespace, which loads with
`clojure.core`, so it needs no require.

A parameter whose type is generic (`S: AsRef<str>`, `T: Ord`) cannot be
inferred. Clorus asks `rustc` which types it accepts, with one `cargo check`
over probes of the candidates for each kind of Clorus value: a string as
`&str` or `String`, an integer as `i64`, `u64`, `i32`, `u32` or `usize`, a
double as `f64` or `f32`, a boolean as `bool`, a collection as a `Vec` of
its items' kind (`Vec<i64>`, `Vec<f64>`, `Vec<String>`, `Vec<bool>`; an
empty one takes any); and, beside them, each type
`rustc` itself named as the one it expected (the `(f64, f64)` of a
`From<(f64, f64)>`), taking any value that converts to it or a copy of a
handle's. The adapter it then generates passes each value as the first of
its kind's types the function accepts, and refuses any other kind of value
with an error saying which kinds the argument takes. A call none of these
settles is probed once more with a collection also as a `Vec` of each other
type its items are passed as (`Vec<u8>`, `Vec<usize>`, `Vec<u32>`, `Vec<f32>`,
...): candle's `Into<Shape>` takes `[2 3]` as a `Vec<usize>`, and sha2's
`AsRef<[u8]>` a byte array as a `Vec<u8>`. Only such calls pay for those
probes. An array the compiler can see is one (`(byte-array [1 2])`, a local
hinted `^doubles`) is passed as a collection of its items. The value of
one of Clorus's own methods (`(.getBytes s)`) is not yet: given to a
generic parameter, it is passed as the first way that settles, so pass a
string or a `byte-array` there.

With two generic arguments, each candidate of one argument is first checked
on its own, the other left for `rustc` to infer, and only the pairs where
neither was rejected are checked together. No `rustc` is given more than
512 probes (`CLORUS_PROBE_BATCH` to change it), so a call with many
candidates does not need one `rustc` holding all of them in memory; a
batch whose `rustc` is killed is checked again in halves. `rustc` checks
a crate on one core, and the probes it rejects are the slow part, so a
large batch is checked as up to four parts at once (`CLORUS_PROBE_JOBS`
to change it, 1 to check batches whole), each part up to 512 probes:
copies of the bridge crate, each with its share of the probes and the
rest of its lines left blank, so what `rustc` says of a probe is at the
line it has in the whole.

A check is a release build in which the bridge crate itself is only
type-checked, not compiled to code: the project's Rust dependencies are
compiled once, as the bridge build after the checks uses them, where
`cargo check` would first compile them once more for their metadata
alone. Cargo runs `rustc` through `clorus` for the bridge crate alone,
which turns its build into a check and splits it into parts; under a
`RUSTC_WORKSPACE_WRAPPER` of the user's own, checks are `cargo check`s,
each batch whole. The wrapper also records how Cargo ran `rustc` for the
bridge crate: the checks after it in the same run, of a bridge crate with
the same manifest, run `rustc` so themselves, without Cargo, which would
spend a second or more on each finding every dependency up to date. A
check so run that fails for a reason no probe accounts for (a dependency
gone from the build directory) is checked again through Cargo.

An argument whose kind the compiler knows is probed only as its kind: the
call gets an adapter of its own, passing a vector of integers only as
`Vec<i64>` (or a type `rustc` named), with no ways for the kinds it can
never be. Known are literals (`(rust/std::iter::zip [1 2] ["a" "b"])`);
locals `let` binds to a known kind (`(let [xs [1 2]] (rust/std::iter::zip
xs ys))`), a local never being bound again; what the compiler proves a
long, a double or a boolean (`^long` parameters, arithmetic on them); and
vectors and sets of items all of one known kind. An argument whose value
only running tells (a parameter, a call's value) is probed in every way,
as above.

What `rustc` settled is kept in the project's `target/` while Clorus, the
crates (`Cargo.lock`) and the local crates' files are the same, judged by
their contents: a copy of the project, a fresh clone with its `target/`
restored, or a CI cache keeps it.

To say the type yourself, hint the argument, as Clojure hints a value's
class: `(rust/std::iter::zip ^"Vec<i64>" xs ^"Vec<String>" ys)`. A hinted
argument is passed as its hint and never probed, and `rustc` infers the
generic parameter from it. Any hint only Rust could mean counts: a string
in Rust's spelling, a Rust primitive (`^i64`, `^f32`) or a path
(`^geo::Point`); a hint Clojure also uses (`^String`, `^long`) means what
it means in Clojure. A hint that is not a Rust type is an error at its
call.

Generic arguments the program gives go last, as `:types` and a vector:
`(HashMap/new :types [String i64])`. A type is a symbol (`String`, `i64`,
an imported Rust type's alias) or a string in Rust's own spelling
(`"Vec<u8>"`). They go on the type when the path names a type's function
(`HashMap::<String, i64>::new`), else on the function
(`std::mem::size_of::<u64>`); when `rustc` rejects them on the type, they
are moved to the function, once. A method takes them the same way, for a
result type its caller picks: `(.to-vec2 t :types [f64])` is Rust's
`t.to_vec2::<f64>()`.

Conversions need no functions of their own. `From` is a call of the type's
`from`: `(Point/from [5.0 6.0])`. An integer passed where Rust takes a
`u8` must fit one, or the call raises saying it does not; to wrap instead,
as Rust's `as` does, Clojure's `unchecked-byte` and `bit-and` say so.

The adapters a project has called are kept in `target/clorus-bridge`
(`calls.json`, and `adapters.json` for the generic ones as probing settled
them), so the next run starts with the same bridge and finds it in the
cache. What probing settled holds while what settled it does: the same
Clorus, `Cargo.lock` and local crates' sources (`settled-by` keeps their
key). A newer Clorus, or a changed crate, settles each call again.

A run settles and builds the calls once the program has loaded, all
together, before `-main`, rather than once for every form. A form that
calls Rust as the file loads (`(def window (g/open ...))`) builds the calls
compiled so far when it first makes one. A call that cannot be built is
the error at the call either way.

The crates a bridge depends on are compiled once for every project: Cargo
builds them in Clorus's cache (`rust-build`, under `CLORUS_CACHE_DIR`), so
a second project depending on gpui checks and links the gpui the first
compiled, in seconds, instead of compiling it again. Each project's own
bridge library is still in its `target`. Past 8 GB the directory starts
afresh, and a part no build has used for a day is removed.

A call `rustc` rejects is a compile error at the call, in `rustc`'s
words:

```
error: src/main.clrs:11:20: geo::volume cannot be called with 1 argument: cannot find function `volume` in crate `geo`
```

A program built ahead of time links the bridge as a static library, with
its crates, and hands it the runtime's table before its first form runs.

### Inline Rust: `rust/defn`

For what has no Clojure spelling and no crate to call, a function can be
written in Rust, and is then called as any Clojure function is:

```clojure
(rust/defn mean
  "The mean of some numbers."
  ^f64 [^"Vec<f64>" xs]
  "xs.iter().sum::<f64>() / xs.len() as f64")

(mean [1.0 2.0 4.5])   ; 2.5
```

- **Types are hints,** as in Clojure: each parameter's Rust type is its
  hint, a symbol (`^f64`, `^String`) or a string for what a symbol cannot
  spell (`^"Vec<f64>"`, `^"&str"`); the return type is the hint on the
  vector (or the name). Without one the function returns nothing: nil.
- **The body is Rust:** its macros (`format!`, `write!`, `vec!`), `use`
  declarations and helper items work there, and the project's Rust
  dependencies are in scope by their paths. No crate is needed to write
  one.
- **Values convert as any Rust function's do:** `Vec` to a vector, `Option`
  to a value or nil, and an `Err` is thrown (or kept as data by
  `rust/try`).
- **A body that does not compile is an error at its `rust/defn`,** in
  `rustc`'s words, naming the line of Rust.

The bridge holds each function in a module named by its Rust, so an edited
body is a new function: a run rebuilds the bridge once, and runs after
that build nothing. It is an escape hatch: a crate stays the way to share
Rust, and Clojure the way to use it.

### Methods

`(.dist p q)` calls `dist` on whatever `p` is, as Clojure's reflection
calls a Java method: the runtime finds the method by the value's Rust type,
the name the program calls it by and how many arguments it is given. When
`p` is no Rust value, the call goes where any `.method` call goes. The
table of methods is filled by the bridge when it loads, from what `rustc`
settled:

- **The types.** Each Rust function the program calls returns a type, and
  each method settled on that type returns another. The bridge names each
  in Rust by an expression that is type-checked and never run, and has
  `rustc` say which type each one is, so a type reached twice is settled
  once, and a type Clorus converts (a `String`, an `f64`) has no methods to
  settle.
- **How the value is passed.** For each type and each method the program
  calls, the bridge tries passing the value as `&self`, `&mut self`, a copy
  (`self`, when the type is `Clone`) and the value itself (`self`
  otherwise), and keeps the first `rustc` accepts. So `&mut self` methods
  change the handle's value, and a `Clone` value is never used up by a
  method taking `self`, as a Clojure value is never consumed; a builder
  that cannot be copied is taken by `.build`, and using it again says what
  took it: "the geo::PathBuilder was taken by PathBuilder.build, which
  takes self by value: this handle holds nothing now".
- **A trait's methods and functions need no import.** `(.bg div color)`
  calls gpui's `Styled::bg` though the program never names `Styled`: when
  `rustc` says a method is a trait's that is not in scope, the bridge
  brings that trait into scope for the call, as `rustc` suggests. So does
  `(.year date)`, chrono's `Datelike::year`, over the private `year` of
  `NaiveDate`'s own. A trait's function is called through the trait:
  `(StdRng/seed-from-u64 7)` is rand's
  `<StdRng as SeedableRng>::seed_from_u64(7)`. When `rustc` names several
  traits that provide it (sha2's `update`, of `Digest` and of `Update`),
  the first is used, since bringing in two would make the call ambiguous.
- **A value that borrows what the call was given or called on** cannot
  outlive the call, so no handle can hold it, and it is used during the
  call. A future (an `async fn` method on `&self`) is awaited, the call
  returning a future already done (see Async). An iterator (`.iter` of a
  `Vec`, `str::chars`, `slice::Iter`, an `impl Iterator + '_`) has its
  items walked and returned as a list, each item as any returned value is:
  `(.coords p)` is `(2.0)`, `(g/letters "hey")` is `(h e y)`. The items are
  copied at the call, never read later. A function's or a method's, alike;
  the bridge tries it when `rustc` says the value borrows. A `Result` or
  `Option` is unwrapped first, as any call's is, though Rust can iterate
  one. What it holds that borrows nothing is an ordinary value, with its
  own methods: `pest_meta::parse_and_optimize` borrows the grammar, yet
  `(let [[builtins rules] (meta/parse-and-optimize grammar)] ...)` gives a
  vector of names and the rules as a Rust `Vec` to pass on. A value that
  is none of these but shows (`Display`) is its text: chrono's
  `(.format date "%d/%m/%Y")` borrows the format string, and is
  `"28/02/2024"`. A value that borrows and does none of these is used
  where it is made: a method called on it there is one Rust call with the
  call making it, so `(.as-str (.find re text))` is regex's `re.find(text)
  .map(|m| m.as_str())`, and `(.as-str (.get (.captures re text) 1))`
  three calls in one. A link's `Err` raises, and its `None` raises as
  calling a method on nil does ("can't call .as-str on nil"). The links'
  arguments are literals or locals (a `let` names any other), and the
  value is never held: `(let [m (.find re text)] ...)` is refused, as is
  an iterator whose items borrow (regex's `.find-iter`). Nested calls of
  values that borrow nothing are made as before, one by one. Clojure's own
  functions on Rust values keep their ways
  (`seq` of an iterator that cannot be copied moves it into a lazy seq).
- **What cannot be called** is said when it is called: a type without the
  method (or not taking that many arguments) is the runtime's "no method"
  error naming the type, and a method that is there but returns a value
  borrowing what it was called on that is neither raises why ("…which
  Clorus cannot hold, and it is neither a future Clorus could await during
  the call nor an iterator whose items it could copy out"), and that a
  method called on it where it is made uses it in one call.

Generic method arguments are settled as a function's are. An error at one
argument may hide another's (gpui's `open_window`, whose options must be
passed before `rustc` says anything of its closure): the bridge probes
again with each argument the probes find, until no new one appears.
Settling is
cached with the bridge (`methods.json`) until a dependency changes. The
methods a bridge registers are those the program's own code calls,
macros expanded in it included (`with-open`'s `.close`).

**Fields.** `(.-x p)` reads a Rust value's public field, as it reads a
record's: `&p.x`, settled as a method of no arguments is, so a field
holding a `Vec<Point>` is a vector of points, one holding a `String` a
string, and one holding a struct a handle of a copy of it, with that
struct's methods and fields (`(.-key (.-keystroke event))` is gpui's
`event.keystroke.key`). A struct that cannot be copied (not `Clone`) cannot
be read out of the value holding it, which says so: "the field Route.path
cannot be read: its value cannot be copied out ...". A
field and a method of one name stay apart: `(.-len v)` is never `.len`.
A value without the field, or whose field is private, raises "no field z
in a geo::Point". A field is read, never set: a type's methods change it.

### Clojure's functions on Rust values

`+`, `count`, `seq` and the rest of the table above are, to the bridge,
methods like any the program calls: `clorus-interop` defines each as a
method of every type with the trait it needs (`clorus_add` for `Add`), and
the bridge settles them on every type the program's values can have, as it
settles `.method` calls. So `(- b a)` on two `Point`s returns whatever
`Point`'s `Sub` does (an `Offset`, a handle of its own), and a type without
the trait has no such function, so Clojure's own error says so (`count is
not supported on a geo::Point`). Unlike a method, these never take the
value: `(seq builder)` leaves the builder as it was.

- **Operators** apply to a Rust value on the left: `(* v 2.0)` is `Mul<f64>`
  of `v`'s type. `(+ a b c)` adds left to right, as Clojure does.
- **`seq`** of a collection walks a copy of it (its `IntoIterator`), so the
  collection is unchanged. An iterator that can be copied is walked as a
  copy too; one that cannot is moved into the seq the first time, and the
  value keeps that seq, so every `seq` of it is the same items. Items are
  taken when first reached, so `(take 2 (counter))` of an endless iterator
  takes two.
- **`get`** is the type's `get`: nil when it gives `None`, and nil for a
  key it cannot take (`(get v -1)` of a `Vec`), as Clojure's `get` is.
- **`count`** is the type's `len()`, without walking it.

Each `(type, function)` pair costs `rustc` one line to rule out, and only
the pairs a type has are probed further, so a program's first run settles
dozens of types in a few checks.

### Closures

A Clorus function is passed where Rust takes a closure (`F: Fn(i64) ->
i64`, `impl FnMut(&T)`, `impl FnOnce() -> T`), and so is what Clojure calls
as a function: a keyword, a map, a set.

```clojure
(g/twice inc 5)                                        ; F: Fn(i64) -> i64
(g/keep-if [1 2 3 4] even?)                            ; impl Fn(&i64) -> bool
(g/sorted-by words #(compare (count %1) (count %2)))   ; -> Ordering
(.map-coords p #(* % 10.0))                            ; a method's, too
```

- **Its shape is Rust's.** `rustc` settles how many parameters the closure
  takes and their types from the function's bound, as it settles any
  generic argument; each argument reaches the Clorus function as a Clorus
  value (converted, or a handle). A reference to a value that cannot be
  copied (`&mut Window`) is lent: see [Values Rust lends](#values-rust-lends).
- **Its value is read as Clojure reads one.** A predicate's (`-> bool`) by
  truthiness, so `nil` is false; a comparator's (`-> Ordering`) by its
  sign, as `compare` returns it; `()` ignores it; other types convert, and
  a value that does not is an error naming the call and the argument.
  Where the bound leaves the return type open (`impl FnOnce() -> T`), the
  closure returns the Clorus value itself. Where it fixes a Rust type with
  no Clojure meaning, a handle of one gives its value, copied when it can
  be, else moved out of the handle, as Rust moves it: gpui's `.hover`
  takes `(fn [style] (.bg style color))`, given a `StyleRefinement` and
  returning it. Where it wants a future, the closure's value is awaited
  (see [Async](#async-rust-futures-as-clojure-futures)).
- **What it throws reaches the caller unchanged.** An exception the Clorus
  function raises unwinds through the Rust code that called it to the
  Clorus code that called into Rust, data and all.
- **It may be kept and run on any thread** (`Send + Sync + 'static`), as a
  Clorus function may.

A closure in a box or behind a reference takes one too, as callback APIs
store their handlers:

```clojure
(g/boxed inc 1)                    ; f: Box<dyn Fn(i64) -> i64>
(g/by-ref #(* % 2))                ; f: &dyn Fn(f64) -> f64
(g/shared long-word? words)        ; f: Arc<dyn Fn(&str) -> bool + Send + Sync>
(.on handlers #(str "a:" %))       ; kept in a Vec<Box<dyn Fn(String) -> String>>, called later
```

`rustc` names the parameter's type (`Box`, `Arc`, `Rc`, `&` or `&mut` of
a `dyn Fn`, `FnMut` or `FnOnce`), and the closure is wrapped so.

#### What a closure returns

Where the bound fixes the return type (`-> bool`, `-> i64`) or leaves it
open, nothing is needed. Where a generic call's type comes from its
closure (gpui's `cx.new(|cx| view)` returns an `Entity<V>` of whatever
the closure returns), the bridge reads the type from the function's last
expression:

```clojure
(.open-window cx (WindowOptions/default)
  (fn [window cx] (.new cx (fn [_] (->Hello "World")))))   ; V is Hello's Rust type
```

- **A constructor** of a type implementing Rust traits (`(->Hello ..)`,
  `(Hello. ..)`) returns that type, as Rust sees it.
- **A Rust call** returns what it returns: `(.new cx ..)` above is an
  `Entity<Hello>`, so `open_window`'s closure returns one too. A call whose
  closure returns another call's value is settled after it.
- **A local** returns what its value does: `(let [view (Hello. "x")] view)`
  is Hello's type, through other locals too; an inner binding of the same
  name hides an outer one.
- **An `if`** returns what both its branches do, when they agree.
- **A hint** says it when the body says nothing: `(fn ^Hello [_] (make))`,
  or a Rust type, `(fn ^"Vec<u8>" [] ...)`.

Each such call is settled on its own, so two calls of `.new` returning
different views are each typed by their closure. An executable `clorus
build` makes calls them as `clorus run` does.

When Rust needs a type that a closure's body doesn't say, the compile
error names the closure to hint:

```
error: Ui.open_window cannot be called with 2 arguments: no kind of value Clorus passes is one it takes; the function given to .new as argument 1 does not say what it returns, which Rust may need to know: return a value of a type that says it, or hint it, as (fn ^Type [...] ...)
```

A call with more than two arguments of generic type is not worked out
(the candidates for each multiply): the error says so, and Rust code
written with `rust/defn`, which names the types, can make the call.

A plain function pointer (`fn(i64) -> i64`) cannot hold a Clorus
function, as it holds no closure: the call is a compile error saying so,
and Rust code written with `rust/defn` can call it with a Rust function.

### Traits: `reify`, `deftype`, `defrecord`, `extend-type`

A Clorus value implements a Rust trait the way Clojure implements a Java
interface: with `reify`, `deftype`, `defrecord` or `extend-type`, naming
the trait an `ns` imports.

```clojure
(ns app (:rust [geo::Shape] [geo::Source] [geo :as g]))

(def square (reify Shape (area [this] 4.0)))
(def circle (reify Shape (area [this] 9.0) (name [this] "circle")))

(g/area-of square)      ; fn area_of(s: impl Shape)
(g/describe circle)     ; fn describe<T: Shape>(s: &T)
(g/dyn-area circle)     ; fn dyn_area(s: &dyn Shape)
(g/boxed-name square)   ; fn boxed_name(s: Box<dyn Shape + Send>)
(.add scene square)     ; fn add(&mut self, s: &dyn Shape): a method's, too

(g/total-area [square circle])  ; fn total_area(s: &[&dyn Shape])
(g/names [square circle])       ; fn names(s: Vec<Box<dyn Shape + Send>>)
(g/largest [square circle])     ; fn largest<T: Shape>(s: &[T])

(let [left (atom 3)]    ; type Item, and next on &mut self
  (g/count-all (reify Source (pull [this] (when (pos? @left) (swap! left dec))))))
```

A type implements it for all its values, its fields its methods' locals:

```clojure
(deftype Rect [w h] Shape (area [this] (* w h)) (name [this] "rect"))
(defrecord Disc [r] Shape (area [this] (* 3.0 r r)))
(deftype Tri [b h])
(extend-type Tri Shape (area [this] (/ (* (.-b this) (.-h this)) 2.0)))

(g/total-area [(->Rect 2.0 3.0) (->Disc 1.0) (Tri. 4.0 1.0) square])   ; with reifies, too
```

- **The methods it leaves out are the trait's defaults.** `square` has no
  `name`, so Rust's default runs; a method the trait requires and the
  reify leaves out is an error at the reify, as is a method the trait does
  not have, or one taking another number of arguments.
- **It is passed as the parameter takes it:** by value, `&`, `&mut` or
  boxed, to a generic parameter (`impl Shape`, `T: Shape`) or a trait
  object (`&dyn Shape`, `Box<dyn Shape>`); `rustc` settles which, as it
  settles any generic argument.
- **A collection of reifies is passed as a slice or `Vec`** of them:
  `&[&dyn Shape]`, `Vec<Box<dyn Shape>>`, `&[T]`, `Vec<T>`. Its reifies
  may differ, each defining its own methods; every item must be a reify
  of the trait.
- **Its methods are called as closures are.** Arguments reach them as
  Clorus values, their values convert as a closure's do, and what they
  throw reaches the Clorus caller unchanged.
- **An associated type** (`type Item`) is a Clorus value: the trait's
  methods take and return Clorus values for it.
- **A method returning `impl Trait`** (a UI toolkit's `render(&mut self,
  ...) -> impl IntoElement`) says which type with a hint on its name, as
  Clojure hints a method's return type:

  ```clojure
  (deftype Card [title]
    View
    (^String title [this] title)                       ; fn title(&self) -> impl Display
    (^Badge body [this depth] (Badge/new title)))      ; fn body(&mut self, depth: usize) -> impl Widget
  ```

  A type with a Clojure meaning (`String`, numbers, collections) is
  converted to; any other is a Rust value the method returns, a copy of
  its value. `rustc` checks the type implements the trait. Leaving the
  hint out is an error at the method saying so; and since one Rust impl
  serves all of a trait's values, two of them hinting one method
  differently is an error too.
- **A program growing at the REPL** reifies a trait with other methods,
  or calls Rust it did not: the bridge is rebuilt and loaded, and code
  compiled before, calling the old library's adapters, reaches the new
  one's, as a call through a redefined var reaches the new definition.
- **How it is built:** for each reify (or type), by the methods it
  defines, the bridge holds a struct wrapping the value and an impl of the trait whose
  methods call the reify's back; and for each trait, an enum of its
  reifies implementing it by calling the variant's methods, which is the
  type a reify is passed as. `rustc` says each method's signature, and
  what the trait requires, in one check.

Not yet: a trait whose methods are generic, or that has constants.

### Async: Rust futures as Clojure futures

An `async fn` (or any function returning a future) returns a Clojure
future, the way Clojure's Java interop gives a `CompletableFuture` to
`deref`: it runs at once, and `deref` waits for its value.

```clojure
(def hello (demo/async-hello))      ; pub async fn async_hello() -> String
(future? hello)                     ; true
@hello                              ; "Hello from async world!"

(mapv deref (mapv demo/sleep-ms [300 300 300]))
                                    ; about 300 ms: the three run at once
(deref (demo/sleep-ms 2000) 50 :still-waiting)
@(.greet (Greeter/new "clorus"))    ; an async method's, too
```

- **Its value converts as any call's does,** once it is ready: a
  `Result`'s `Err` and a panic are rethrown by `deref`, as Clojure's
  `future` rethrows: an `:execution` exception caused by the Rust error,
  whose `ex-data` holds it as `:rust/error`. `rust/try` cannot make data of
  it, since the call itself succeeds; catch it at the `deref`.
- **`realized?`, `future?`, `future-done?` and `deref` with a timeout** work
  as on any Clojure future.
- **Where it runs:** each async call on a thread of the runtime's cached
  pool by default, as Clorus's `future` runs (an idle thread an earlier
  call left, or a new one when none is idle, as Clojure's pool); when a crate the program uses depends on tokio
  (directly, or through a crate such as reqwest), on one tokio runtime per
  process, as tokio's futures need, its tasks sharing tokio's threads,
  however often the bridge is rebuilt. The bridge reads which from the
  resolution of the project's crates (`Cargo.lock`).
- **A future that is not `Send`** (one holding an `Rc`) runs to its end on
  the calling thread, and the call returns a future already done.
- **A future that borrows** what it was called on or given, as an `async
  fn` method on `&self` or `&mut self` does (tokio's `TcpListener::accept`,
  `AsyncWriteExt::write_all`), cannot outlive the call, so it is awaited
  during the call, the borrow held meanwhile, and the call returns a future
  already done: `@(.accept listener)` is written as any async call's
  `deref`, and blocks the calling thread until a connection comes, as
  Java's `ServerSocket.accept` does. Run it in a `future` to go on
  meanwhile.
- **`future-cancel` stops the Rust work,** as Rust cancels: the future is
  dropped at once, waking it if it waits on a timer or a socket, so what
  it holds (a connection, a timer, tasks it owns) goes with it. `deref`
  then throws, one already waiting too, as on Clojure's cancelled future.
  Code that blocks without awaiting (a long computation in the `async fn`)
  stops only at its next `.await`, as in Rust.
- **A Clorus function where Rust awaits one,** a parameter `F: Fn(T) -> Fut`
  with `Fut: Future<Output = U>`, `AsyncFn(T) -> U`, or a handler returning
  a boxed future (`Box<dyn Fn(T) -> Pin<Box<dyn Future<Output = U> +
  Send>>>`, futures' `BoxFuture`), is passed as a closure returning a
  future, an async closure, or one returning its future boxed, as the
  parameter says: `@(t/then-inc (fn [x] (* x 10)) 4)`. Each call runs the function on a
  Clorus thread, never the executor's, so a slow one, or one waiting on
  other async calls, holds up no tokio worker; a Clorus future it returns
  (another async call's) is waited for, Rust getting its value. What it
  throws reaches the outer `deref`, data and all. Rust futures are lazy:
  the function runs when the future is first polled; dropped, the future
  leaves a running function to its end, as Clojure's future does.

### Streams

A Rust `Stream` (`futures_core::Stream`, which tokio, reqwest, sqlx and
most async crates use) is walked the way Clojure walks a blocking channel
or a reader: an item is pulled only when asked for, so nothing is read
ahead and a slow reader slows the stream.

```clojure
(doseq [row (db/rows sql)] (process row))           ; one item at a time
(into [] (comp (filter active?) (map :amount)) s)   ; transducers
@(.next s)                                          ; one item, as a future; nil at the end
(a/onto-chan!! (a/chan 32 xf) s)                    ; a channel, only when asked
(with-open [s (ws/messages url)] ...)               ; .close drops the stream
```

- **It keeps its own Rust methods.** A value has the same methods
  however it reaches Clorus: returned directly, through a future, or as a
  stream. A channel's receiver is a stream and still has `recv` and `len`:

  ```clojure
  (let [[tx rx] (channel/bounded 4)]
    @(.recv rx)        ; its own method
    (vec (seq rx)))    ; walked as a stream
  ```

  Each item is an owned value with its own methods too. It stays usable
  after the stream is closed:

  ```clojure
  (with-open [s (demo/greeters ["Ada" "Alan"])]
    (doseq [person (take 2 (seq s))]
      (println @(.greet person))))
  ```

- **The stream is a value, like a reader:** each `seq` of it goes on from
  where the last stopped, as `line-seq` of a reader does. Read it from one
  place at a time.
- **`(.next s)`** gives the next item as a Clorus future, `nil` at the end,
  as a closed channel gives `nil`.
- **An `Err` item throws when it is read**; the stream may go on after it,
  as Rust allows.
- **`(.close s)` drops the stream,** as Rust cancels it, so what it holds
  (a connection, a timer) goes; `with-open` calls it.
- **Channels:** `onto-chan!!` reads it on a thread, putting each item before
  reading the next, so at most one item is read ahead of the channel.
- **Calls run in tokio's context** when the crates use tokio, as code under
  `#[tokio::main]` does: a plain function that makes a timer or a socket
  (`tokio::time::interval`) finds its runtime.

The bridge supports streams when a crate the program uses depends on
`futures-core`, as `Cargo.lock` says.

Not yet: a `Sink` (writing into a stream), and streams that are not
`Send`.

### Serde: Clorus data as Rust data

When the crates use serde, Clorus data passes where Rust takes serde data,
and comes back from where Rust gives it, with the mapping Clojure's JSON
libraries use:

```clojure
(json/to-string {:a 1 :tags ["x" nil] :role :admin})  ; {"a":1,"tags":["x",null],"role":"admin"}
(json/from-str "{\"a\": [1, {\"b\": null}]}")        ; {"a" [1 {"b" nil}]}
(people/greet {:name "Ann" :age 41 :role :admin})     ; fn greet(p: Person), Person: Deserialize
(people/oldest [ann bo])                              ; fn oldest(ps: Vec<Person>)
```

- **Where Rust takes `T: Serialize`** (`to_string(&T)`), any value passes
  as its data, after every other way of passing it: `nil` is serde's none,
  a keyword or symbol its name, vectors, lists, sets and seqs sequences,
  maps maps. A BigInt is the integer it is; a ratio a double.
- **Where Rust takes a type that is `Deserialize`** (a `Person`, a
  `Vec<Person>`), a value is read into it: a map for a struct, its keys
  keywords or strings; an enum's unit variant a keyword (`:admin`), another
  a map of one entry (`{:custom "ops"}`). What does not fit says why:
  `people::greet: argument 1: missing field `age``. A handle of the type
  is passed as before, its value copied.
- **Where Rust gives a type its caller chooses** (`from_str::<T>`), the
  value is Clorus data. A map's keys are what the format says (a JSON
  object's are strings), as `clojure.data.json` reads them;
  `clojure.walk/keywordize-keys` makes them keywords.
- **Keys are not renamed.** Clojure's `:nick-name` matches a Rust field
  `nick_name` when the type says `#[serde(rename_all = "kebab-case")]`, as
  serde types written for Clojure-style data do.

The bridge supports serde when a crate the program uses depends on it, as
`Cargo.lock` says.

A Rust value of a type that is `Serialize` is data too, through Clojure's
`clojure.datafy`:

```clojure
(d/datafy (people/person "Di" 30))   ; {:name "Di", :age 30, :tags ["new"], :role {:custom "ops"}, :nick-name nil}
(json/to-string (people/person "Ed" 50))           ; passed as itself
(json/to-string {:lead (people/person "Ed" 50)})   ; inside Clorus data: as its data
```

- **`datafy`** gives a struct as a map with keyword keys, a unit variant
  as a keyword, any other variant as a map of its keyword to its content,
  a tuple as a vector, a map with the keys it serializes. The data carries
  `:clojure.datafy/obj` (the Rust value) and `:clojure.datafy/class` in its
  metadata, as Clojure's does.
- **A type that is not `Serialize`** stays itself under `datafy`, as any
  value Clojure cannot turn into data does, and inside Clorus data serde
  cannot write it: `a people::Secret is not data serde can write`.

### Borrowing

A handle's value follows Rust's borrowing rules, checked as it is used:
any number of `&` borrows at once, or one `&mut`. A borrow another thread
holds is waited for; one the same call holds that conflicts (passing a
handle both as `&mut self` and as an argument) is an `:illegal-state`
error, never a deadlock. A parameter `&T` borrows a handle's value for the
call; a parameter `T` of a type Clorus does not convert to gets a copy of
it, or, when it cannot be copied (nor read from data), the value itself:
the handle is used up, as by a method taking `self`, and using it again
names the call that took it, as Rust's "value moved here" does ("taken by
geo::path_of, which takes its argument 1 by value").

### Buffers

An array is copied each time a Rust function takes it as a slice, since
Clorus code may write it at any time. A **buffer** is lent instead: a run
of primitive elements whose memory Rust owns, of a fixed size, made by
`rust/buffer`.

```clojure
(def xs (rust/buffer (float-array [1 2 3])))   ; a copy of an array, its type
(def ys (rust/buffer :float 1024))             ; 1024 zeros
(k/scale xs 2.0)          ; fn scale(xs: &mut [f32], k: f32): changes xs itself
(k/dot xs xs)             ; fn dot(a: &[f32], b: &[f32]): one buffer, lent twice
(float-array xs)          ; copied out: [2.0 4.0 6.0]
```

- **A `&[T]` borrows it shared, a `&mut [T]` exclusively,** for the call,
  given a buffer of `T`s (`:float` for `f32`, `:double` for `f64`, `:int`
  for `i32`, `:long` for `i64`, `:byte` for `i8` and `u8`, and so on).
  A `&[T]` given a buffer of another type converts its items, as an
  array's; a `&mut [T]` takes only a buffer or array of `T`s.
- **Rust's rules are checked as it is lent.** The same buffer as `&mut`
  and as anything else in one call (`(k/add-into xs xs)`, through two
  names or one) is an `:illegal-state` error before Rust runs; so is
  reading a buffer while a call this thread is in holds it `&mut` (from a
  callback the call makes), at once rather than waiting forever. After the
  call returns or fails, the buffer is usable again.
- **Threads wait their turn.** A borrow another thread holds is waited
  for. A call lending several buffers takes them in one order whatever its
  arguments' order, so two threads lending `a` and `b` in opposite orders
  never wait for each other forever.
- **Clorus code reads it as a collection.** `count` is its length, which
  never changes; `nth` and `get` read one element under a short shared
  borrow; `seq`, `vec` and `reduce` work on a copy taken at once, never a
  view a later write changes; the array constructors copy it out.

Ten element-wise kernels over a million floats, each a call, take 1.3 to
1.6 ms on a buffer, what the same calls take in Rust; with the copy in and
the copy out, 3.5 to 5 ms; on an array copied each call, 16 ms.

### Values Rust lends

A closure, or a reify's or type's method, may be passed a reference to a
value Rust keeps (`f(&mut counter)`, a UI framework's `&mut Window`). One
to a value that can be copied (`&i64`, `&String`) arrives as a copy, as
before; one to a value that cannot is **lent**: a handle reaching Rust's
value itself, for as long as the call into Clorus runs.

```clojure
(g/with-counter (fn [c] (.bump c 5)))              ; f: impl Fn(&mut Counter): changes Rust's counter
(g/peek-counter (fn [c] (.get c)))                 ; f: impl Fn(&Counter) -> i64
(g/use-tool (reify Tool (apply [this c] (.bump c 2) (.get c))))   ; fn apply(&self, c: &mut Counter)
```

- **Its methods are found** as for any handle: the bridge learns the
  types the program is lent from the functions and traits it uses, and
  the types of values a closure is given, not lent (`.hover`'s
  `StyleRefinement`), which it owns as any handle's value.
- **Lent by `&mut`, its methods may change it;** by `&`, only those taking
  `&self` run, and one taking `&mut self` is an `:illegal-state` error.
- **It is gone once the call returns.** Kept (in an atom, a closure, a
  future) and used later, it is an `:illegal-state` error saying so,
  never a use of memory Rust has freed; the same for one passed to a
  callback that runs later (an async one's). It is never taken by value.
- **It is passed on to Rust as Rust passes it on,** while its call runs:
  to a parameter taking `&T` or `&mut T` (`(g/bump-counter c 5)`, gpui's
  `(.focus handle window cx)`), lent `&mut` to either, lent `&` to `&T`
  only. A value whose type has lifetimes (gpui's `Context<'_, V>`) is not:
  one parameter could take it with longer lifetimes than it was lent for
  ("the geo::Scope<'_> is lent to Clorus code by the call running, and
  its type borrows for that call, so it cannot be passed to Rust").
- **It is passed as what it derefs to,** as Rust's deref coercion passes
  it, where Rust takes `&` or `&mut` of that: gpui's `Context<'_, V>` where
  `&mut App` is taken (`(.focus handle window cx)` in `render`), lent
  `&mut` to either, lent `&` to `&` only. Whatever its own lifetimes, the
  type it derefs to is passed only when `rustc` names it with none, so
  nothing the call lent outlives it; one kept past its call is gone, as
  any lent value is.
- **A value whose type has lifetimes has its methods all the same,**
  while its call runs (`(.bump s 2)` on a `&mut Scope<'_>`, gpui's
  `Context<'_, V>`), except one whose value keeps those lifetimes, which
  would outlive the call: one returning a borrow of the value is refused
  as any such method is, and one returning a value of a type with the
  lent lifetimes in it (`fn label_ref(&self) -> LabelRef<'a>`) is an
  `:illegal-argument` error ("Labeled<'_>.label_ref: its value borrows
  from the Labeled<'_> Rust lends Clorus code for a call, so it cannot be
  kept past that call").

A function Rust calls back from C or Objective-C code (a GUI toolkit's
event loop) cannot unwind through it: an exception it does not catch is
printed, with a note saying so, and the program exits with status 1,
rather than aborting with no message.

### Threads

Clorus values cross threads. A handle of a `Send` type can be used from any
thread, its borrows guarding its value: threads calling `&mut self`
methods on one value take turns, and when the type is also `Sync`,
threads share `&` borrows at once. A type that is not `Send` stays on the
thread that made it: using it from another is an `:illegal-state` error.
The last reference to one may still go on another thread: its drop is then
sent to its own thread, which runs it the next time it calls into Clorus,
makes a Rust value, or ends. Only a value whose thread has already ended is
leaked, as no thread is left that may drop it.

## Milestones

| Milestone | What it delivers | Status |
|---|---|---|
| **M0** Cargo-native dependencies | `[rust-dependencies]` as Cargo specs; `clorus add`/`remove`; the bridge crate, its cache and loader; `clorus-interop` and the runtime's table; handles as host objects | Done |
| **M1** Calls | `(:rust [path :as alias])` imports; adapters generated for function, associated-function and by-path method calls; fully qualified `rust/std::...` paths; `Result` and `Option` unwrapped; generic arguments settled by rustc probes; errors at the call; the bridge built as the program loads and linked into AOT executables | Done |
| **M2** Handles and methods | `.method` calls found by the value's type, settled by rustc for every type the program's values can have; `&self`, `&mut self` and `self` receivers; borrowing checked as Rust's; types that are not `Send` kept on their thread; `:types` generics; generic arguments taking the types rustc names (`From`); operators, `count`, `seq` and `get` through the types' traits. The older wrapper path removed: `(use rust.x)` is an error saying to import in `ns` | Done |
| **M3** Results and contracts | `rust/try`, and an `Err`'s value in its exception's data; `:only` and `:rename` in Rust imports; inline Rust (`rust/defn`), whose body is where Rust's macros are used; a crate's typed contract (`.clri`), and `clorus interface` writing one | Done |
| After M3 | Closures: a Clorus function where Rust takes one, its shape settled by `rustc` | Done |
| After M3 | Rust traits implemented with `reify`: passed by value, `&`, `&mut` or boxed, to generic parameters and trait objects, and in collections of them; default methods kept; associated types as Clorus values | Done |
| After M3 | Async: an `async fn` returns a Clojure future, run at once on a thread or, when the crates use tokio, on tokio's runtime; `deref` waits and rethrows its error; `future-cancel` drops the Rust future; Clorus functions where Rust awaits a callback; streams walked as seqs | Done |
| After M3 | Serde: Clorus data where Rust takes `T: Serialize` or a `Deserialize` type, and back where Rust gives a type its caller chooses; `datafy` of a `Serialize` Rust value | Done |

## Candidate sugar

Forms that may join `rust/defn` once real programs show they are wanted,
each a macro over what exists, with no new reader syntax:

- **Type aliases for hints:** `(rust/type Points "Vec<f64>")`, then
  `^Points xs`.
- **A body from a file:** `(rust/defn mean ^f64 [^"Vec<f64>" xs]
  (rust/include "native/mean.rs"))`, with no quotes to escape and an
  editor's Rust support for the code.

## Seeing what `rustc` was asked

`CLORUS_BRIDGE_PROBES=<dir>` keeps each check the bridge runs: the probe
source (`NNN.rs`) and `rustc`'s messages (`NNN.json`), numbered in the
order they ran. It is for working on the bridge, when a call is refused
and the error does not say why.

## Building against the API source

All of Clorus's knowledge of a crate's API goes through one interface. Its
first source is the crate's own source and `rustc` probes, on the stable
toolchain. A source reading rustdoc's JSON (nightly today) can be added
beside it, for REPL completion and "did you mean" errors, without changing
adapters or the compiler.
