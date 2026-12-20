# Compute: numerics, SIMD, tensors and GPU in Clorus

Status: design, agreed direction (2026-12-19). Nothing here is implemented
beyond the foundations listed under "Where we are".

## Goal

Programs that games, graphics and machine learning need (vertex buffers,
physics, image filters, neural networks) should be written in Clorus and
run at the speed of Rust, on the CPU's cores and on the GPU, without
leaving Clojure's way of programming: values, pure functions, and one small
vocabulary of sequence functions.

## What we take from other languages

| From | Lesson | In Clorus |
|---|---|---|
| Clojure | Values, pure functions; `reduce`, transducers; `clojure.core.reducers/fold` for parallel reduction | Tensors are values; transducers are the fusion model; `fold` is CPU parallelism |
| Futhark | Pure second-order array functions (`map`, `reduce`, `scan`, `filter`) can be fused and run in parallel | The same functions, through transducers, compiled to one fused loop or kernel |
| Mojo | Progressive typing: dynamic by default, typed where speed matters; SIMD types as values; compile-time parameters | Clojure's type hints (`^double`, `^floats`); `vec`/`mat` types; widths and shapes known when compiling |
| Odin | Data-oriented design: struct-of-arrays layouts, fixed-size math types, arena memory | Typed-array fields; `vec3`/`mat4`; arenas for per-frame data |
| NumPy | Broadcasting and slicing; native libraries behind a friendly surface | Tensor broadcasting and views; Rust crates through interop |
| PyPy | A tracing JIT specializes hot loops on the types it sees, behind guards | The Copy-and-Patch tier: untyped code made fast without hints |

## Guardrails: keeping Clojure's simplicity

1. **No second vocabulary.** Tensors are reducible and seqable; `map`,
   `reduce`, `transduce`, `into` and `fold` work on them. A tensor
   library adds only what has no sequence equivalent: shape, reshape,
   slicing, broadcasting, matmul.
2. **Values first.** A tensor is immutable. Editing in place happens in a
   scope that cannot leak, as `transient`/`persistent!` do for
   collections.
3. **Speed is added, not a different language.** Code first works
   dynamically; type hints and typed arrays make it fast; the same code
   then compiles for SIMD or the GPU when it stays in the pure, typed
   subset. The compiler says why when code cannot be compiled that way.
4. **No new syntax** beyond type hints and, for kernels, one marking form
   that declares a function stays in the compilable subset.

## Layers

```
Clorus code (Clojure semantics)
  ├─ functional compute: map/filter/reduce/scan over tensors (fusion, parallel)
  └─ native kernels: SIMD types, typed buffers, layouts, GPU workgroups
              │
      Clorus typed IR (one IR: optimization, specialization, lowering)
              │
   LLVM CPU (SIMD, threads) · wgpu · Metal · CUDA
```

One IR serves every target. The typed IR is the same one the optimization
phase introduces for unboxed numbers; the GPU backends are further ways of
lowering it, not separate compilers.

## Plan, in order

1. **Typed arrays** (done): `long-array`, `double-array`, `float-array`
   and the rest store unboxed, contiguous elements.
2. **Primitive type hints**: `^long`/`^double` locals, arguments, returns
   and `deftype` fields compiled to raw `i64`/`f64`, as Clojure's;
   `aget` on a hinted array reads a raw number.
3. **Clojure coverage**, including `clojure.core.reducers` (`fold`): CPU
   parallelism over a work-stealing pool.
4. **Rust interop**: `glam`, `nalgebra`, `wgpu`, `candle`/`burn` usable
   from Clorus as libraries before the native layer exists.
5. **Typed IR, SIMD types**: `vec2`/`vec3`/`vec4`, `quat`, `mat4` as
   unboxed values; SIMD lowering of typed loops.
6. **Tensors on the CPU**: typed buffer plus shape and strides; views
   without copying; broadcasting; element-wise and reduction operations
   fused through transducers; matmul.
7. **GPU**: kernels from the pure, typed subset; wgpu first (one backend
   for every platform), then Metal and CUDA for peak speed.

## Open questions

- How a kernel's restrictions (no allocation, no dynamic dispatch) are
  declared and reported: a marking form, or inferred with an explanation.
- Tensor element types beyond `f32`/`f64`/`i32`/`i64` (`f16`, `bf16`)
  for machine learning.
- Memory transfer between CPU and GPU: explicit, or managed by the tensor.
