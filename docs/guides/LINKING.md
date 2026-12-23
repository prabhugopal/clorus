# Linking system libraries

An executable `clorus build` makes links the runtime, the project's Rust
bridge and the C++ standard library. A program that needs more, such as a
system library or a macOS framework a Rust crate uses without linking it
itself, names it in `Clorus.toml`:

```toml
[link]
libraries = ["X11", "GL"]           # -lX11 -lGL
frameworks = ["AppKit", "Metal"]    # macOS: -framework AppKit -framework Metal
```

- `libraries` are passed to the linker as `-l` flags, on every platform.
- `frameworks` are passed as `-framework` flags on macOS and ignored
  elsewhere. `CoreFoundation` and `Security` are always linked.
- Duplicates are removed.

`[link]` applies to `clorus build`. Under `clorus run`, the Rust bridge is a
library Cargo builds, linked as each crate's own build script says, and the
runtime is already in the `clorus` process.

## When a symbol is missing

`Undefined symbols for architecture arm64: "_OBJC_CLASS_$_NSWindow"` (or
`undefined reference to XOpenDisplay` on Linux) names a symbol of a library
nothing linked. Find which library or framework defines it (macOS:
`nm -gU` on the framework binary; Linux: `nm -D`) and add it to `[link]`.
