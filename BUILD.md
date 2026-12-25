# Building Clorus

## Requirements

- Rust (stable), with `cargo`
- LLVM 18, found through `LLVM_SYS_181_PREFIX`:
  - macOS: `brew install llvm@18`, then `export LLVM_SYS_181_PREFIX=$(brew --prefix llvm@18)`
  - Linux: the distribution's `llvm-18-dev` (or `llvm18-devel`), with
    `LLVM_SYS_181_PREFIX=/usr/lib/llvm-18`
- A C compiler (`cc`): `clorus build` links executables with it

## Build

```bash
cargo build --release --workspace     # or: make, or scripts/build/build.sh
```

Always build the whole workspace. It produces the two things the toolchain is:

- `target/release/clorus`: the compiler, JIT, REPL and project tool, in one
  binary
- `target/release/libclorus_runtime.a`: the runtime, which `clorus build`
  links into every executable. Building only the `clorus` binary leaves an
  older archive behind, and executables then link against stale runtime code.

The compiler built in the repository runs from there as it is
(`./target/release/clorus run`): it finds the standard library in the source
tree it was built from, and the runtime archive beside it.

## Install

```bash
scripts/install/install.sh            # or: make install; another directory: make install INSTALL_DIR=...
export PATH="$HOME/.clorus/bin:$PATH"
```

The script builds first, then replaces the installed toolchain as a whole:

```
~/.clorus/
├── bin/clorus
├── lib/libclorus_runtime.a
├── stdlib/            the standard library's sources
└── .previous/         the toolchain this install replaced
```

It finishes by running a small program on the JIT and building it ahead of
time with the installed toolchain, and fails if either does not work.
An installed `clorus` finds its standard library and runtime archive in the
installation it is part of; `CLORUS_HOME` names another installation, and
is looked in after that.

## Test

```bash
make test        # both of the below
cargo test --workspace --release
./tests/run_all_tests.sh
```

[`docs/guides/TESTING.md`](docs/guides/TESTING.md) describes the suite, its
settings, and the other checks: parity with Clojure, error snapshots, REPL
transcripts, project tests, and the reference-count checking build.

## Caches

Compiled code is cached under the user's cache directory (on macOS
`~/Library/Caches/clorus`, on Linux `~/.cache/clorus`; `CLORUS_CACHE_DIR`
overrides it): the standard library's expanded forms, JIT objects, and the
object file of each source file built ahead of time. Entries are keyed by the
compiler binary and the code, so a rebuilt compiler never reuses another's,
and the caches trim themselves. Deleting the directory is always safe.

## Platforms

CI builds and tests on macOS (Apple Silicon) and Linux (x86-64). Intel macOS
and AArch64 Linux build the same way but are not tested in CI. Windows is not
supported yet.

## See also

- [README.md](README.md)
- [The `clorus` command](docs/guides/CLI_REFERENCE.md)
- [The language](docs/reference/LANGUAGE_SPEC.md)
