# Debugging memory and reference counts

Clorus values are reference counted. Code generation and the runtime place
`clorus_retain`/`clorus_release` calls; a missing release leaks, an extra
one frees a value that is still in use. This page covers the tools for
finding either.

## Normal builds do no tracking

In a normal build, retain is one relaxed atomic increment and release is
one atomic decrement (release ordering, then an acquire fence before the
value is freed, as in Rust's `Arc`). There are no locks, environment
lookups or side tables on this path.

## The `debug-rc` build

Build the compiler and runtime with reference-count debugging into a
separate target directory, so your normal build is untouched:

```sh
CARGO_TARGET_DIR=target/debug-rc \
  cargo build --release --workspace --features clorus-runtime/debug-rc
```

Programs compiled by `target/debug-rc/release/clorus` (both engines) then:

- **abort on a double free**, printing where the value was first freed and
  the backtrace of the second free. A double free is always a compiler or
  runtime bug;
- honour these environment variables:

| Variable | Effect |
|---|---|
| `CLORUS_DEBUG_RELEASE=1` | Log every release |
| `CLORUS_DEBUG_RELEASE_BT=1` | Record a backtrace for each free (shown on a double free) |
| `CLORUS_DEBUG_ALLOC_BT=1` | Record an allocation backtrace for each value, and print it for traced values (slow: use with `CLORUS_DEBUG_PTR`) |
| `CLORUS_DEBUG_PTR=0x…` | Trace retains, releases and the free of one pointer |
| `CLORUS_DEBUG_TAG=Vector` | Trace the allocations, retains and releases of values of one kind (`Long`, `Vector`, `HashMap`, …): a value allocated and never deallocated is a leak |
| `CLORUS_SAFE_VALUE=1` | Never free: keeps a crashing program alive while you investigate |

Run the whole suite this way:

```sh
CLORUS_BIN=./target/debug-rc/release/clorus ./tests/run_all_tests.sh
```

## AddressSanitizer

For use-after-free and leaks outside reference counting, build with ASan
(nightly):

```sh
RUSTFLAGS="-Zsanitizer=address" CARGO_TARGET_DIR=target/asan \
  cargo +nightly build --workspace --target x86_64-apple-darwin
```

## Common causes

- **A missing case in a code generator `match`**: a new expression form
  that does not retain what it stores, or releases what it only borrowed.
- **A borrowed value returned as owned**: returning a parameter or a local
  read directly from a function (`retain_if_bare_symbol_alias` handles the
  known cases).
- **Read then retain on shared state**: reading a pointer another thread
  can replace, then retaining it. Read and retain under the same lock (see
  `ClorusAtom`).
