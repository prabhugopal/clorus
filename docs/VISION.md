# Vision

Clorus is Clojure, compiled to native code, with Rust as its host.

Clojure's design is the point: immutable data, functions over it, a REPL to
grow a program in, and macros to shape the language to a problem. Clorus
keeps all of it, and changes what runs underneath: no JVM, native code
through LLVM, reference counting instead of a collector, and Rust's crates
as the libraries a program reaches for, as Clojure reaches for Java's.

## What it should be

1. **Clojure, unchanged.** Code that runs on Clojure runs on Clorus and
   gives the same results; the test suite runs on Clojure 1.12 too. The
   only differences are the JVM's own: Java interop, and error messages
   that name no Java classes.
2. **Rust, as a host.** Import a crate in `ns` and call it as Clojure calls
   Java: functions, methods, Rust values held as Clojure values, closures
   passed both ways, errors as exceptions or data. Rust syntax only at the
   edges; `rustc` settles what each call needs.
3. **Native.** Programs start fast, run without a VM, and build to one
   executable. Numeric code with type hints runs at Rust's speed; ordinary
   code at least as fast as Clojure on the JVM.
4. **Fit for engines.** A game engine, a renderer or a model's inference
   loop should be writable in Clorus: unboxed math, flat typed data,
   predictable memory with no pauses, and compute on the CPU and GPU, while
   keeping Clojure's simplicity.

## Where it stands

- The language and `clojure.core` behave as Clojure's (see
  [CORE_COVERAGE.md](CORE_COVERAGE.md)); what beta needs is in
  [BETA.md](BETA.md).
- Rust interop calls functions, methods and closures, with contracts for
  crates that want them (see [RUST_INTEROP.md](RUST_INTEROP.md)).
- Compute and graphics are designed in [design/COMPUTE.md](design/COMPUTE.md);
  performance is measured in [design/PERFORMANCE.md](design/PERFORMANCE.md).

## Next

1. Interop: Clorus types implementing Rust traits, and async.
2. Performance: non-atomic counts for values one thread holds, unboxed
   numbers inferred without hints.
3. Tooling: an nREPL server, and a documentation site.
4. Compute and graphics: vector and matrix types, tensors, kernels on the
   CPU and GPU.
5. A baseline JIT (copy-and-patch) for faster starts and REPL edits.
