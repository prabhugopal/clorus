# Memory: reference counting

## Decision

Clorus values are reference counted, not traced by a garbage collector.

- **No pauses.** Memory is freed when the last reference goes, a little at
  a time, so a frame loop or a server has no collector to wait for. The
  quality bar is a game engine written in Clorus.
- **Rust values are dropped on time.** A Rust value Clorus holds is dropped
  when its last reference goes, as Rust code expects: files close, locks
  release, GPU buffers are freed.
- **Nothing runs beside the program.** No collector thread, no heap to size
  and no write barriers in generated code.

The cost is a count update at each retain and release. The compiler leaves
out the ones it can prove unneeded, and the plan below removes most of the
rest.

## How it works

- **A count in every heap value's header.** Retain is a relaxed atomic
  increment. Release is an atomic decrement with release ordering, then an
  acquire fence before the value is freed, as Rust's `Arc` does it.
- **Immediates are not counted.** Small integers and other immediates are
  encoded in the pointer itself and never allocated. Constants the compiler
  emits are marked uncounted and never freed.
- **Ownership is explicit in the calling convention.** Each runtime function
  documents whether it borrows or takes its arguments and whether its
  result is owned; code generation places retains and releases to match.
- **Value boxes come from per-thread slabs**, carved in order as a bump
  allocator does; a box freed on another thread goes to a shared depot.
- **Transients** update a collection in place while one owner holds it, as
  Clojure's do.

## Cycles

Clojure's values are immutable, so a value cannot refer to itself. A cycle
needs a reference type (an atom, a ref, an agent or a var) that holds a
value which, directly or not, holds the same reference type. Such a cycle is
leaked, as an `Arc` cycle is in Rust. Programs rarely build one, and none of
the standard library does.

## Checking it

The `debug-rc` build aborts on a double free, and traces one value's or one
kind of value's counts to find a leak; the suite runs on it as part of every
full check. See
[DEBUGGING_MEMORY.md](../guides/DEBUGGING_MEMORY.md).

## Planned

- **Non-atomic counts** for values only one thread can reach, checked with
  ThreadSanitizer: most values never leave the thread that made them.
- **Fewer count updates**, by inferring more ownership in code generation:
  a value passed on at its last use needs no retain and release.
