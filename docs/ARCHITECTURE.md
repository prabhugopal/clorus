# Architecture

Clorus compiles Clojure to native code with LLVM. A program loads the way
Clojure loads one: each top-level form is read, its macros expanded by
running them, and it is compiled and run before the next form is read, so
a macro can use anything defined before it. `clorus run` does this in a JIT
session; `clorus build` loads the program the same way, then compiles it
ahead of time into an executable.

```mermaid
flowchart LR
  A[".clrs source"] --> B["reader<br/>text → forms"]
  B --> C["macro expansion<br/>running macros"]
  C --> D["parser<br/>forms → AST"]
  D --> E["codegen<br/>AST → LLVM IR"]
  E --> F["JIT session<br/>clorus run, REPL"]
  E --> G["object files<br/>clorus build"]
  F --> H["runtime<br/>values, collections, concurrency"]
  G --> H
  H <--> I["Rust bridge<br/>a project's crates"]
```

## Crates

| Crate | What it holds |
|---|---|
| `clorus-syntax` | The reader (text to data forms, every reader macro), the parser (expanded forms to the AST), destructuring, positions. No dependencies. |
| `clorus-codegen` | LLVM code generation (through inkwell): special forms, functions and closures, unboxed numbers where types are known, calls into the runtime, calls into the Rust bridge. |
| `clorus` | Loading programs: macro expansion, the JIT session (`load.rs`), the startup standard library cache, the JIT's and the AOT build's machine-code caches, locating the runtime archive. |
| `clorus-runtime` | Everything a compiled program calls: values and reference counting, persistent collections, seqs and laziness, numbers, strings, printing and reading, vars and namespaces, protocols and multimethods, atoms, agents, refs and STM, futures, core.async channels, exceptions. Linked into executables as `libclorus_runtime.a`. |
| `clorus-interop` | The boundary between Clorus values and Rust: what generated adapters convert values through, reaching the runtime only through a versioned table. |
| `clorus-bridge` | A project's Rust bridge: generates an adapter for each kind of Rust call, settles each call by asking `rustc`, builds the project's crates once and the adapters beside them with Cargo, and loads them (or links them into an executable). |
| `clorus-cli` | The `clorus` command: projects and `Clorus.toml`, `run`, `build`, `test`, `add`, `interface`, and packages. |
| `clorus-repl` | The REPL: read, evaluate in the JIT session, print. |

The standard library is Clorus code, in `stdlib/`: `clojure.core` and the
other `clojure.*` namespaces, `clorus.*` namespaces of Clorus's own, and
`rust`, the interop forms. The runtime holds what cannot be written in
Clorus or must be fast; everything else is in the standard library.

## Values

Every value is a pointer to a reference-counted heap object with a tag,
except small integers and other immediates, which are encoded in the
pointer and never allocated. See [design/MEMORY.md](design/MEMORY.md).
Collections are persistent (hash array mapped tries, 32-way vectors) with
transients for batch updates; seqs are lazy where Clojure's are, see
[design/LAZY_SEQUENCES.md](design/LAZY_SEQUENCES.md).

## Rust interop

A project's Rust calls go through one generated crate, the bridge, built by
Cargo against its `[rust-dependencies]`, with `rustc` settling what each
call needs. See [RUST_INTEROP.md](RUST_INTEROP.md).

## Errors

Errors are Clorus's own, with no Java class names, and point at the form
that raised them. See [design/ERRORS.md](design/ERRORS.md).
