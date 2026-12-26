# Clorus performance: where the time goes, and the plan

First measured 2026-12-08 at commit `f0dc081`; [where it stands](#where-it-stands-2026-12-22)
was measured 2026-12-21 at `208a62f`, on the same machine. Everything here
comes from the code and from running it, not from other docs. Reproduce the
runtime numbers with:

```
cargo run --release -p clorus-runtime --example core_costs
```

(`crates/clorus-runtime/examples/core_costs.rs`: it calls the same
`extern "C"` runtime functions that generated code calls, with the same
retain/release pattern.) Machine: Intel Mac, macOS 15.

## Summary

Compiled Clorus is slow at anything numeric or allocation-heavy. A tight
float loop is **about 1,500–2,200× slower than plain Rust**, and
`conj`-ing a million items takes 21 s. Most of that is not the language
design. It is debugging code left on in every run:

| Benchmark | Now | Debug tracking off (scratch patch) | Plain Rust |
|---|---:|---:|---:|
| Spring stepped 1M times (4 float ops a step) | 10.1–15.6 s | 0.82 s | 7 ms |
| `conj` 1M numbers onto a vector | 21.0 s | 1.38 s | 2–4 ms (`Vec::push`) |
| `assoc` 100k keys into a map | 3.8–4.0 s | 0.56 s | |
| Keyword literal evaluated 1M times | 55–60 ms | 56 ms | |
| One retain + release | 32–1,467 ns (grows the longer it runs) | 32 ns | ~5 ns |

Switching the tracking off (step 1 below) gives **7–15×** at once. After
that, the float loop is still **about 120× slower** than Rust, because
every number is a heap allocation. Closing that gap (step 3, unboxed
numbers) is the real work.

**Step 1 is done** (commit `0539f13`, measured 2026-12-13 with
`cargo run --release -p clorus-runtime --example core_costs`, same machine,
before and after):

| Benchmark | Before | After | Plain Rust |
|---|---:|---:|---:|
| Spring stepped 1M times | 10.9 s | 0.37 s (50× Rust) | 7 ms |
| `conj` 1M numbers onto a vector | 19.8 s | 1.0 s | 2–3 ms |
| `assoc` 100k keys into a map | 3.7 s | 0.42 s | |
| Alloc + release a double | 1,983 ns | 60 ns | 56–65 ns (`Box`) |
| One retain + release | 1,314 ns | 17 ns | |

Removing the global lock and the metadata lookup on free did better than
the scratch patch (0.82 s on the spring), so step 2's estimate is
already reached for the float loop.

## Where it stands (2026-12-22)

Measured on the same Intel Mac, JIT and ahead of time giving the same times;
Clojure 1.12 ran the same code on the same machine the same day. Each figure
is the mean of five runs after five warm-up runs.

| Benchmark | 2026-12-08 | 2026-12-21 | Now | Clojure | Plain Rust |
|---|---:|---:|---:|---:|---:|
| Spring stepped 1M times, `loop` with doubles | 10–15 s | 5–7 ms | 5–7 ms | 6–10 ms | 6.5 ms |
| `conj` 1M numbers in a `loop` | 21 s | 508 ms | 298 ms | 32 ms | 2 ms |
| `conj!` 1M numbers onto a transient | | 542 ms | 168 ms | 26 ms | |
| `(into [] (range 1000000))` | | 1,756 ms | 141 ms | 26 ms | |
| `(count (range 1000000))` | | 1,240 ms | 0 ms | 0 ms | |
| `(reduce + (range 1000000))` | | | 44 ms | 6 ms | |
| `(reduce + v)`, `v` a 1M vector built once | | | 31 ms | | |
| `assoc!` 100k keys onto a transient map | | 427 ms | 89 ms | 14 ms | |
| `assoc` 100k keys onto a map in a `loop` | | | 427 ms | 26 ms | |
| `(into {} (map (fn [i] [i i]) (range 100000)))` | | | 207 ms | 21 ms | |
| `(frequencies ...)` of 100k numbers | | | 88 ms | 12 ms | |
| `nth` 1M times on a 1,000-item vector | | | 88 ms | 16 ms | |
| One retain + release | 32–1,467 ns | 17 ns | 17 ns | | |
| `(count (doall (map inc (range 1000000))))` | | | 218 ms (591 before chunks) | 57 ms | |
| `(count (doall (filter odd? v)))`, `v` a 1M vector | | | 577 ms (1,038 before) | 48 ms | |
| `(reduce + (map inc (range 1000000)))` | | | 336 ms | 21 ms | |
| `doseq` over `(range 1000000)` | | | 174 ms | 18 ms | |

Done since the first measurement:

- **Step 1** (debug tracking only in the `debug-rc` build), as described below.
- **Step 3's core:** `^long` and `^double` hints on parameters, `let` and
  return values compile to machine arithmetic, with primitive entry points
  between hinted functions; `loop` locals holding numbers stay unboxed
  without hints, which is why the unhinted spring loop is as fast as Rust;
  `long` arithmetic checks overflow, as Clojure's does.
- **Step 2, in part:** integers from -128 to 1024, `nil`, `true` and
  `false` are shared values that are never allocated or counted; type errors
  in arithmetic throw (`ClassCastException`), as in Clojure. Other numbers'
  boxes come from a per-thread pool, and a freed number goes straight back
  to it.
- **Step 4, in part:** typed arrays (`long-array`, `double-array` and the
  rest) hold unboxed values.
- **Compiled code is cached:** the standard library's expanded forms, JIT
  objects, and each source file's object file ahead of time (a warm `hello`
  builds in about 1 s).
- **Collections, as Clojure builds them:**
  - `range` of longs is a `LongRange` (`crates/clorus-runtime/src/range.rs`):
    `count` and `nth` in constant time, `reduce` a counting loop.
  - `reduce` goes through `IReduceInit` (`crates/clorus-runtime/src/interfaces.rs`):
    a vector, range or vector seq reduces itself leaf by leaf, as does a
    type implementing `IReduceInit`; anything else walks its seq.
  - Transients edit in place (`crates/clorus-runtime/src/transient.rs`):
    `conj!` on a vector or set and `assoc!` (or `conj!` of a pair) on a hash
    map change nodes no persistent collection shares, and copy the ones
    that are shared, so the collection a transient came from never changes.
  - `vec`, `into`, `set`, `mapv`, `filterv`, `frequencies` and `group-by`
    build through transients, as Clojure 1.12 defines them.
  - A vector's tail buffer is shared by the vectors conj'ed from one
    another and sized to the vector (2 slots for a pair, doubling to 32);
    a vector literal is built in one step.
  - A lazy seq or `delay` cell is one spin lock, with no operating-system
    lock or allocation when it is forced.
  - Seqs are chunked, as Clojure's: a vector's seq, a range and `chunk-cons`
    hand out up to 32 items at a time, and `map`, `filter`, `keep`,
    `concat`, `doseq` and `dorun` make one lazy cell per chunk instead of
    one per item. `reduce` and `count` step a chunk at a time.
  - A string literal is a constant, made once and shared, as Clojure's
    are; before, every evaluation copied the text into a new string (each
    call of `even?` made one).
  - A value's list of classes is computed once per class and borrowed,
    not copied on every `instance?` check.
  - Small runtime structs (a cons cell, a seq cursor, a range, a chunk)
    come from the same per-thread slabs as value boxes, not the system
    allocator.

The remaining gap to Clojure has three causes, found by profiling:

1. **Every number above 1024 is a heap box.** Building a million-number
   vector allocates a million boxes, beyond what the per-thread pool can
   recycle, and the boxes end up scattered in memory: reducing a vector
   whose numbers were shuffled takes 3× as long as one built in order.
   Clojure allocates its boxes from a moving GC's bump pointer. The fix is
   step 2's tagged integers, which the unboxed-types work brings: small
   numbers held in the value pointer itself, never allocated.
2. **Persistent updates are path copies with reference counts.** An
   `assoc` at 100k keys copies about four trie nodes and retains every
   sibling in each copy, about 190 atomic operations, and freeing the old
   version releases them again. Clojure copies the same nodes but counts
   nothing. The fix is reuse in place: when the compiler knows a value is
   at its last use (`m` in `(recur (assoc m k v) ...)`), and nothing else
   holds it, the update changes it in place, as Koka and Lean do. Map trie
   nodes also always have 32 slots; Clojure's bitmap nodes hold only the
   slots in use, which matters for memory more than for time.
3. **Reading a global var takes a lock and a retain** (about 25 ns), where
   Clojure's is a volatile read.

## What the code did on 2026-12-08

### 1. Debug tracking runs on every allocation and free
`crates/clorus-runtime/src/value.rs`:

- `record_alloc` (every `Value::long`, `Value::double`, …) reads the
  environment (`std::env::var("CLORUS_DEBUG_ALLOC_BT")`), then locks three
  global mutexes (`FREED_PTRS`, `FREED_INFO`, `FREED_ALLOC_INFO`) to remove
  the new address from "freed" sets.
- `clorus_release` reads `CLORUS_SAFE_VALUE` and `CLORUS_DEBUG_RELEASE`,
  takes the global `VALUE_RC_LOCK` (`ValueRcSection::enter`), checks
  `FREED_PTRS` (a double-free guard), and on free inserts the address into
  `FREED_PTRS`, reads more environment variables, and locks `ALLOC_INFO`.
  `value.rs` has 18 `std::env::var` calls.
- `FREED_PTRS` only shrinks when the allocator reuses an address, so it
  grows with the number of distinct addresses ever freed. A
  retain + release took 32 ns at the start of a run and 1,467 ns after the
  benchmark's earlier sections had run.
- Every free also locks the global metadata table (`value_meta_clear` in
  `deallocate_value`), because metadata is kept in a side table keyed by
  address.

The double-free guard and `CLORUS_SAFE_VALUE` ("skip all deallocation to
avoid UAF/double-free crashes") show that reference-counting bugs exist
and are being caught at run time rather than fixed. Turning the guard off
by default needs those bugs found first (step 1).

### 2. Every number is boxed, and every operation is a call
- `Value` is a 24-byte heap object: an atomic refcount, a tag and an 8-byte
  payload (`value.rs`, `struct Value`). `Value::double(n)` is a `Box::new`.
- `(+ a b)` compiles to `call clorus_add(a, b)` (`codegen/arithmetic.rs`),
  which checks both tags and allocates the result. There is no path where
  codegen emits a plain `fadd` on `f64` registers. `f64_type()` appears
  only in conversions and FFI.
- Number literals are boxed each time they are evaluated:
  `Expr::Double(n) => self.box_number(...)` in `codegen/mod.rs`.
- There were no type hints (`^double`, `^long`) in the parser or the
  codegen, and no type inference. (Since done: see above.)
- A type error in arithmetic prints to stderr and returns `nil`
  (`clorus_add`'s `_ =>` arm) rather than throwing.

With the tracking off, one boxed operation costs about 100 ns: allocation
and free about 100 ns (a bare `Box` of the same size costs 57–64 ns on this
Mac's allocator), plus the call and tag checks.

### 3. Keyword literals take a global lock each time
`Expr::Keyword` compiles to `clorus_keyword("name")` at every evaluation.
That locks the global intern table and hashes the string (about 55 ns).
The keyword could be resolved once, when the module loads.

### 4. What is already sound
- Vectors are a real 32-way persistent trie with a tail
  (`vector.rs`, `PersistentVector`). Maps are a persistent hash trie
  (`map.rs`, `ClorusHashMap`). With the tracking off, `conj` is about
  1.3 µs per item, which is mostly allocation.
- Calls to known `defn`s are direct LLVM calls (`codegen/mod.rs`,
  `functions` map). `loop`/`recur` compile to a real loop with phi nodes.
- Keywords are interned, so keyword equality is pointer equality.

### 5. Other limits found in the code
- **Rust interop** (then a wrapper generator, since replaced by the bridge
  of `docs/RUST_INTEROP.md`): numbers, `bool`, `String`/`&str`, `*mut u8`,
  `*const u8`, opaque handles, and `Option`/`Result` of pointer-shaped
  types. No `Vec`, slices, structs by value, generics or callbacks, so a
  batch of numbers could not cross in one call.
- **Targets** (`crates/clorus-cli/src/commands.rs`): only
  `TargetMachine::get_default_triple()`. Output is an executable, or a
  `-shared` library for packs. Compiled functions take and return
  `Value*`. There is no iOS or cross-compilation option.
- **Toolchain:** inkwell is pinned to `llvm18-1`. On this Mac LLVM 18 has
  since been replaced by 21–23 in Homebrew, and the existing `clorus`
  binaries no longer start (they load `libz3.5.1.dylib`, now 5.4).

## The plan

Ordered by gain for the effort. Each step ends with `core_costs` numbers
recorded here.

### Step 0: build again, and measure in CI (days)
- Move to an LLVM that Homebrew still ships (check which LLVM versions
  inkwell supports), or document pinning `llvm@18`.
- Add `core_costs` and a few whole-program benchmarks (`fib`, n-body,
  spectral norm, binary trees, a `reduce` over a 1M vector) to CI. Record
  their times and fail on large regressions.

### Step 1: debug tracking only when asked (days). Done: 9–77×
Done: tracking is behind the `debug-rc` feature (`src/rc_debug.rs`, see
`docs/guides/DEBUGGING_MEMORY.md`), the decrement uses `Arc`'s ordering, the
global lock is gone, and a header flag replaces the metadata lookup on
free. The suite run with double-free detection found two hidden bugs
(`set!`, an atom test), both fixed. Still to do from this step: the
AddressSanitizer and ThreadSanitizer runs, in CI.

The original plan:
- Read the debug environment variables once (`OnceLock<bool>`). When none
  is set, `record_alloc` returns at once and release does not touch
  `FREED_PTRS`, `FREED_INFO`, `FREED_ALLOC_INFO` or `ALLOC_INFO`. A scratch
  patch doing exactly this gave the second column above.
- Better: put the tracking behind a cargo feature (`debug-rc`), so normal
  builds don't contain it.
- Before the double-free guard goes, find the bugs it hides: run the test
  suite with the guard reporting rather than tolerating double frees,
  under AddressSanitizer, and fix each one.
- Replace the metadata side table with a "has metadata" bit in the header
  (or a metadata slot on collections), so freeing a value never takes a
  lock.
- Remove the global `VALUE_RC_LOCK`: atomic refcounts don't need it. In a
  single-threaded benchmark it cost about 10 % (0.82 s → 0.74 s); under
  threads it serialises every retain and release. Run the STM and channel
  stress tests under ThreadSanitizer first.

### Step 2: cheaper boxes (a week). Expected: about 2× on what remains
- **Constants made once:** number, keyword and string literals become
  module-level globals built when the module loads, with an "immortal"
  refcount that retain/release skip. No allocation and no intern lock per
  evaluation.
- **Small integers cached** (say −128…1023), and `nil`, `true` and `false`
  as immortal singletons.
- **A faster allocator for `Value` cells:** a per-thread free list of
  24-byte cells, or mimalloc. About half of each boxed operation is now
  `malloc` and `free`.
- **Arithmetic type errors throw**, as Clojure does, instead of returning
  `nil`.

### Step 3: unboxed numbers (weeks). Expected: numeric loops within 1–3× of Rust
This is the step that changes what Clorus can be used for.

- **Type-directed unboxing in codegen.** Within a function, track which
  locals are known to be `long` or `double`: literals, arithmetic results,
  `^double`/`^long` hints, and FFI functions returning `f64`/`i64`. Keep
  those in LLVM registers and emit `fadd`/`fmul`/`icmp` directly. Box only
  where a value escapes: stored in a collection, passed to an unknown
  function, or returned from a function without a primitive signature.
- **Primitive signatures.** `(defn step ^double [^double x ^double v] …)`
  also generates an entry point taking and returning `f64`. Direct calls
  between such functions never box. This is how Clojure on the JVM gets
  its numeric speed.
- **`loop`/`recur` with primitive bindings,** so phi nodes carry `f64`
  rather than `Value*`.
- **Overflow and promotion:** decide whether `long` arithmetic checks for
  overflow, as Clojure's does, before emitting plain `add`.
- **Later, if still needed: NaN-boxing or tagged immediates,** making
  `Value` a 64-bit word that holds numbers without allocation. That
  changes every runtime function's signature (about 17,000 lines of
  runtime and 18,000 of codegen), so do it only if step 3's unboxing leaves
  too much on the table.

### Step 4: batched data across the Rust boundary (a week or two). Partly done

Done by the bridge (see `docs/RUST_INTEROP.md`): `Vec`, slices and Rust
structs cross (collections by conversion, a copy; structs as handles), and a
Clorus function is passed as a Rust closure. Open: a typed number array
passed to `&[f64]`/`&mut [f64]` without copying.

- A typed number array value (`double-array`, `long-array`), backed by a
  `Vec<f64>`/`Vec<i64>`, with `aget`/`aset`/`alength` compiled to direct
  loads and stores when the type is known.
- Bridge `&[f64]`, `&mut [f64]` and `Vec<f64>` (and `i64`, `u8`) to that
  value without copying where possible, and `#[repr(C)]` structs as opaque
  values with field accessors.
- Callbacks: let Rust call a Clorus function through a C function pointer
  plus an environment pointer.

### Step 5: embedding and other targets (weeks)
- A `--target` option passed to LLVM's target machine, and a
  `staticlib` output with C-callable entry points that take plain C types
  (generated from primitive signatures, step 3).
- iOS: ahead-of-time only (no JIT on iOS), with the runtime cross-compiled
  as a static library.

### Expected results
| After | Float loop vs Rust | `conj` 1M |
|---|---|---|
| Today | ~1,500–2,200× slower | 21 s |
| Step 1 | ~50× slower (measured after) | 1.0 s (measured after) |
| Step 2 | ~50× slower (estimate) | ~0.6 s (estimate) |
| Step 3 | 1–3× slower in hinted numeric code (estimate) | unchanged; collections stay boxed, as in Clojure |

## Using Clorus for a game or graphics engine

An assessment for two engines written by the same author:

- **Ezhil** (`~/Workspace/jank/ezhil`): ASCII animation, with jank for
  scenes and behaviour, C++ for simulation and shading, and Metal for
  drawing. About 4,800 lines of jank (library and examples) and 6,200 of
  C++. jank calls about 30 `ezhil_*` C++ functions. Values cross as text
  lines in a scene protocol, plus numbers, and "jank never touches pixels".
- **Thirai** (`~/Workspace/github/thirai`): a Rust engine (geometry, flood
  fill, recognition, rapier physics; about 10,000 lines) with a C ABI used
  by two SwiftUI apps (Varai, Visai) on macOS, iPadOS and iOS.

| Goal | Verdict |
|---|---|
| Rewrite Thirai's engine in Clorus | Not worthwhile. It is all number-crunching, and rapier can't be called directly (generics). The Swift apps need a C-callable library for iOS. Rust is already the right language for this layer. |
| Write the apps' UI in Clorus | No. SwiftUI stays in Swift. |
| An Ezhil-like engine on the Mac: a Rust core, with Clorus for scenes, rules and game logic | **The right shape, possible after steps 0–1.** Strings and opaque handles already cross, which covers an Ezhil-style protocol, and small per-frame logic is fine even boxed. Step 4 makes it pleasant (batches instead of text). |
| The same on iPad/iPhone (Visai levels and rules in Clorus) | Needs step 5, ahead of time only, with no live REPL on the device. |

The pattern that works for both engines is the one Ezhil already uses:
**the engine stays native (Rust), and Clorus is the layer above it**, for
data, rules and behaviour, calling the engine in batches. Clorus's
advantage over jank there is Rust instead of C++; today that boundary is
narrower (numbers, strings, handles), and step 4 widens it.

## How this was checked
- Code read at `f0dc081`: `crates/clorus-runtime/src/{value,arithmetic,vector,map,keyword}.rs`,
  `crates/clorus-codegen/src/codegen/{mod,arithmetic,calls,functions}.rs`,
  `crates/clorus-cli/src/{rust_ffi,commands}.rs` (the wrapper generator,
  since removed).
- `cargo test -p clorus-runtime` on a clean copy of HEAD: 94 passed,
  1 ignored.
- Benchmarks: `core_costs` on HEAD. The "debug tracking off" column is a
  scratch patch (not committed) that reads the environment once, skips the
  four tracking tables unless a `CLORUS_DEBUG*`/`CLORUS_SAFE_VALUE`
  variable is set, and, for the lock measurement, skips `VALUE_RC_LOCK`.
- Not run: the compiler crates and `.clrs` tests. They need LLVM 18, which
  is not installed on the measuring machine. The estimates for steps 2–3
  are estimates, not measurements.
