# Dependencies and packages

A Clorus library is shared as source, as a Clojure library is a jar of
its source and a Rust crate a `.crate` of its source. The program that
depends on it compiles it with its own compiler, so a library works with
any Clorus and carries no copy of `clojure.core`: the program provides
that, once.

## Depending on a library

In `Clorus.toml`:

```toml
[dependencies]
mylib = { path = "../mylib" }               # a library's directory
geometry = { path = "libs/geometry-1.0.0.clip" }  # a packaged library
```

A path is relative to the `Clorus.toml` that names it. In a workspace, a
member's own paths are relative to the member, and the entries of the
root's `[workspace.dependencies]` (which members name with
`{ workspace = true }`) to the workspace root.

The library's source directories join the program's source path, so its
namespaces are required as the program's own are:

```clojure
(ns app.main
  (:require [mylib.core :as mylib]))
```

A namespace is found at the path its name gives, under a source directory,
as in Clojure: `mylib.core` at `src/mylib/core.clrs` (or `.clrs`), with `-`
in a name written `_` in the path. The file must declare that namespace;
one that declares another is an error, as in Clojure.

A library's own dependencies are resolved in turn, and its
`[rust-dependencies]` join the program's (a Rust crate the program names
itself stays the program's).

Git dependencies and a package registry are not supported yet.

## Packaging a library

```bash
clorus pack                       # <name>-<version>.clip
clorus pack --output dist/mylib.clip
```

`clorus pack` checks that the library compiles, then archives, as a ZIP
file:

- `Clorus.toml`
- its source directories (`build.src`, or `src`)
- its README and license files
- the Rust crates it depends on by a path inside it

A Rust crate it depends on by a path outside it cannot travel with it:
`clorus pack` refuses, and asks for the crate to be moved inside, or named
by version. Build output (`target/`) and hidden files are left out.

A program that depends on a `.clip` unpacks it under its
`target/deps/` and uses it as it would the library's directory.

`clorus install mylib-1.0.0.clip` copies a package into
`~/.clorus/packages` (or `libs/`, with `--local`), for projects to depend
on by path.

## Packages from older Clorus versions

Before December 2026 a `.clip` held compiled code (LLVM bitcode and an
object file) instead of source. That code linked only with the Clorus
that compiled it, and each package carried its own compiled copy of the
standard library, so two of them could not be linked into one program.
Such a package is now reported as holding compiled code: rebuild it with
`clorus pack` in its project.

The `[build] stdlib = false` setting, which compiled a library without
the standard library to avoid that copy, no longer has an effect:
`clojure.core` is always loaded, as in Clojure. A manifest that still sets
it gets a warning.
