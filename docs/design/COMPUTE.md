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

1. **One vocabulary.** Tensors are reducible and seqable; `reduce`,
   `transduce`, `into` and `fold` work on them. A `tensor/` function
   means what the Clojure function of the same name means and returns a
   tensor (as `mapv` beside `map`); the rest (shape, reshape, slicing,
   broadcasting, matmul) has no sequence equivalent.
2. **Values first.** A tensor is immutable. Editing in place happens in a
   scope that cannot leak, as `transient`/`persistent!` do for
   collections.
3. **Speed is added, not a different language.** Code first works
   dynamically; type hints and typed arrays make it fast; the same code
   then compiles for SIMD or the GPU when it stays in the pure, typed
   subset. The compiler says why when code cannot be compiled that way.
4. **No new syntax** beyond type hints and metadata, and the two forms
   that mark the restricted contexts, `defcompute` and `defkernel`.

## Data-oriented, the Clojure way

Data-oriented design and Clojure agree: plain data, and functions over it.

- **Data is plain values.** A struct-of-arrays layout is a map of
  columns, `{:x (tensor/f32 ...) :y (tensor/f32 ...) :vx ...}`: ordinary
  Clojure data, printable and comparable. No classes are needed.
- **Systems are pure functions.** A frame is `(defn step [world dt] ...)`
  returning a new world; the loop is `(iterate #(step % dt) world)`. Replay,
  undo, testing one frame and parallel systems follow from nothing being
  shared and mutated.
- **Speed comes from representation, not mutation.** Views (slices,
  reshapes) share a buffer, as persistent vectors share structure; a new
  tensor is fused out of the old one in one pass; and a value nothing else
  references (reference count 1) may have its buffer reused in place,
  invisibly to the program.
- **Mutation is scoped.** Writing in place happens between
  `tensor/transient` and `tensor/persistent!`, and the mutable value cannot
  leave that scope.
- **Small fixed data are records.** `(defrecord Vec3 [^double x ^double y
  ^double z])` is a value whose fields are stored unboxed.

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

## Three execution contexts

| Capability | `defn` | `defcompute` | `defkernel` |
|---|---|---|---|
| Dynamic Clojure values | Yes | Restricted | No |
| Persistent maps and sets | Yes | At compile time | No |
| Managed allocation | Yes | Runtime-managed outputs | No |
| Rust crate calls | Yes | Registered operations | Device-compatible only |
| File and network I/O | Yes | No | No |
| Recursion | Yes | Restricted | Initially no |
| Typed numeric operations | Yes | Yes | Yes |
| Mutable native buffers | Yes | Controlled | Explicit |
| GPU thread ids, workgroup memory, barriers | No | Compiler-managed | Yes |
| Macros | Yes | Yes | Yes, expanded before checking |

`defcompute` is functional compute (the Futhark model): the compiler fuses,
parallelizes and places it. `defkernel` is a native kernel (the Mojo model):
the program controls threads, memory and synchronization.

Restrictions are checked after macro expansion, over every function a
kernel or compute function can reach. A macro may produce kernel code; it
cannot get around the checks.

### Declarations are metadata

Kernel constraints, parameter types and memory access are Clojure metadata,
which the compiler reads as part of the program's meaning:

```clojure
(defkernel vector-add
  {:target :gpu, :workgroup-size [256 1 1], :requires #{:shader-f16},
   :bounds-check :checked, :math-mode :strict}
  [^{:type (buffer f16) :access :read} a
   ^{:type (buffer f16) :access :read} b
   ^{:type (buffer f16) :access :write} out
   ^u32 n]
  (let [i (gpu/global-id :x)]
    (when (< i n)
      (native/store! out i (+ (native/load a i) (native/load b i))))))
```

| Key | Meaning |
|---|---|
| `:target` | `:cpu`, `:gpu` or portable |
| `:workgroup-size` | GPU workgroup dimensions |
| `:requires` | hardware capabilities the kernel needs |
| `:access` | `:read`, `:write` or `:read-write` per buffer |
| `:bounds-check` | memory access safety policy |
| `:math-mode` | floating-point optimization policy |
| `:address-space` | storage, uniform, workgroup or private |
| `:specialize` | compile-time specialization parameters |

### Checking pipeline

kernel source → macro expansion → type and effect checking → memory safety
(access, bounds, aliasing) → parallel safety (barriers, uniformity, races)
→ device capability validation → validated kernel IR → target lowering.

Diagnostics name the rule and the cause, for example:

```
error[E-KERNEL-001]: prohibited host effect
println requires host I/O, which is unavailable in device execution.
```

## Macros in compute code

Macros expand before any check or lowering, so compute code keeps all of
Clojure's macros:

- **Threading macros.** `->`, `->>`, `as->`, `cond->`, `some->` and `doto`
  expand to plain calls, so `(->> xs (tensor/map f) (tensor/filter p)
  (tensor/reduce + 0))` reaches the compiler as one nested pipeline: the
  shape fusion works on. Threading costs nothing.
- **Macros that generate kernels.** Unrolling, tiling and choosing a
  version per element type are ordinary macros. Their output is checked
  as hand-written code is: a macro cannot put host effects or managed
  values into a kernel.
- **Specialization.** `:specialize` parameters (tile sizes, element types)
  are known when macros run, so a macro can branch on them: compile-time
  parameters, as Mojo's, written as Clojure macros.
- **Diagnostics through expansion.** An error in expanded code names the
  source position and the macro it came from.

## Effects

Effects are inferred, and declared effects are checked, never trusted. Only
the leaves (runtime primitives and Rust imports) carry effects, in one
table; every other function's effects are inferred from what it calls. There
is no list of forbidden functions.

| Effect | Meaning | In a GPU kernel |
|---|---|---|
| `:pure` | no observable side effects | allowed |
| `:buffer-read`, `:buffer-write` | native memory access | allowed |
| `:atomic` | atomic memory operations | where supported |
| `:barrier` | workgroup synchronization | restricted |
| `:device-local` | device-local temporaries | allowed |
| `:host-io` | files, network, console | prohibited |
| `:gc-allocation` | managed object allocation | prohibited |
| `:dynamic-dispatch` | runtime polymorphism | initially prohibited |
| `:host-ffi` | arbitrary native host calls | prohibited |
| `:throw` | host exceptions | prohibited |

Effects help CPU code too: a `:pure` function can be folded in parallel,
memoized and reordered safely.

Barriers follow WGSL's uniformity rules: every invocation of a workgroup
must reach the same barrier. Data races are prevented conservatively at
first: a kernel writes only the element its own thread id indexes; any other
write needs atomics or an explicit `unsafe` form.

## Native numeric types

A native type system beside Clojure's numbers, which are unchanged:

| Types | Use |
|---|---|
| `bool` | conditions and masks |
| `i8` `u8` `i16` `u16` | quantization, images, compact data |
| `i32` `u32` | GPU indexing and arithmetic |
| `i64` `u64` `i128` `u128` | systems and large integers (128-bit on the CPU) |
| `f16` `bf16` | graphics, ML inference and training |
| `f32` `f64` | general GPU and scientific computing |
| `fp8-e4m3` `fp8-e5m2` | specialized ML workloads |
| `complex64` `complex128` | FFT, signal processing |

Clojure's hint names stay valid and map onto these: `^long` is `i64`,
`^double` `f64`, `^float` `f32`, `^int` `i32`; `^longs`, `^doubles`,
`^floats` are buffers of them. Packed `int4` and other quantized formats are
storage formats with explicit packing and dequantization.

Storage, arithmetic, accumulation and output types are separate: a tensor
stored as `bf16` may be summed in `f32`.

## Devices and memory

- **Capability registry.** Each backend reports what it supports (element
  types, workgroup limits, features), queried from the actual device. A
  fallback that changes precision is explicit and reported, and a strict
  kernel fails instead.
- **Device-resident by default.** Intermediate tensors stay on the device;
  data moves only when the program asks. Printing a device tensor shows
  its descriptor and never downloads it silently.
- **Waiting is `deref`.** A dispatch returns a pending result, as a
  `future` does; `@` waits for it. Synchronization is visible in the code.
- **Lifetimes.** Submitted work holds a reference to every buffer it uses
  until it completes, so dropping a Clojure reference never frees memory a
  kernel is still using. The runtime tracks CPU and GPU access, in-flight
  submissions, completion, views sharing an allocation, and pooling.
- **Address spaces:** storage, uniform, workgroup and private, declared in
  kernel metadata.

## Implementation foundation

- `half` (`f16`, `bf16`), `bytemuck` (plain-data buffers), `wgpu`, `naga`.
  GPU code is produced as a `naga` module from the typed IR, which `naga`
  turns into WGSL, MSL or SPIR-V; the IR stays the single source.
- Evaluate CubeCL before writing a complete GPU kernel compiler.
- Tensor descriptor: a typed allocation plus shape, strides and offset;
  views share the allocation.
- A backend interface, so new targets do not change the tensor API.
- The compiler's primitive types are built from the start to grow into the
  full native type list; the first step enables Clojure's `long` and
  `double`.

## First GPU milestone

Executable kernel types `i32`, `u32`, `f32`, optionally `f16`; `bf16` exists
as a storage type before every backend computes in it. First test device: a
Radeon Pro 560X through Metal, which has no `bf16`.

## Proposed API (samples, not yet implemented)

Effects, device functions and kernels:

```clojure
(defn square {:effects #{:pure}} [^f32 x] (* x x))

(defn read-config {:effects #{:host-io :gc-allocation}} [path] (slurp path))

;; A device function: callable from kernels, checked where it is defined.
;; A pure defn whose inferred effects allow it (square) is callable too.
(defdevice calculate {:effects #{:pure}} [^f32 x] (+ (square x) 10.0))

;; Invalid: not every invocation of the workgroup reaches the barrier.
(when (zero? (gpu/local-id :x))
  (gpu/workgroup-barrier))

(defkernel block-reduce
  {:workgroup-size [256 1 1]}
  [^{:type (buffer f32) :access :read} input
   ^{:type (buffer f32) :access :write} output
   ^u32 n]
  (let [scratch (gpu/workgroup-array :f32 256)
        lid     (gpu/local-id :x)
        gid     (gpu/global-id :x)]
    (native/store! scratch lid (if (< gid n) (native/load input gid) 0.0))
    (gpu/workgroup-barrier)
    (loop [stride 128]
      (when (> stride 0)
        (when (< lid stride)
          (native/store! scratch lid (+ (native/load scratch lid)
                                        (native/load scratch (+ lid stride)))))
        (gpu/workgroup-barrier)
        ;; integer halving: quot, not / (which makes a ratio in Clojure)
        (recur (quot stride 2))))
    (when (zero? lid)
      (native/store! output (gpu/workgroup-id :x) (native/load scratch 0)))))
```

Precision and capabilities:

```clojure
(def result
  (tensor/matmul a b {:input-dtype :bf16 :accumulate-dtype :f32 :output-dtype :bf16}))

(gpu/capabilities device)
;; {:backend :metal, :device-kind :discrete, :features #{:f32 :f16 :atomic-i32},
;;  :memory-model :separate, :max-workgroup-size 256, :max-workgroup-memory 32768,
;;  :native-bf16 false, :native-f64 false}

(defcompute attention
  {:precision {:preferred :bf16, :fallback [:f16 :f32], :on-unsupported :fallback}}
  [q k v]
  ...)
;; strict: {:preferred :bf16, :on-unsupported :error}
```

Memory placement and explicit transfers:

```clojure
(def a (native/buffer :f32 1000000 {:memory :host}))
(def b (native/buffer :f32 1000000 {:memory :pinned}))
(def c (native/buffer :f32 1000000 {:memory :device, :device gpu0}))
(def d (native/buffer :f32 1000000 {:memory :shared, :device gpu0}))

(def device (gpu/device :auto))
(def queue  (gpu/queue device))
(def host-data (tensor/random [1024 1024] {:dtype :f32, :device :cpu}))
(def upload (gpu/upload queue host-data))
(def result
  (gpu/dispatch queue square-kernel
    {:elements 1048576, :depends-on [(:event upload)]}
    (:buffer upload)))
(def download (gpu/download queue (:buffer result) {:depends-on [(:event result)]}))
(def output @download)   ; as (gpu/await download): wait only when the CPU needs it
```

High-level, device-resident by default:

```clojure
(def result
  (compute/with-device :gpu
    (let [a (tensor/ones [4096 4096] :bf16)
          b (tensor/random [4096 4096] :bf16)]
      (tensor/softmax (tensor/relu (tensor/matmul a b))))))

(tensor/device result)               ; still on the GPU
(tensor/to-device result :cpu)       ; explicit transfer
(tensor/inspect result {:limit 10})  ; explicit, visible synchronization
```

Values first:

```clojure
(def a (tensor/f32 [1 2 3 4]))
(def b (tensor/map #(* % 2) a))      ; a is unchanged

(defcompute transform [xs]
  (->> xs
       (tensor/map #(* % %))
       (tensor/filter #(> % 100))
       (tensor/reduce + 0)))

;; In-place work in a scope that cannot leak, as transient/persistent!
(-> (tensor/transient input)
    (tensor/scale! 2.0)
    (tensor/add! 10.0)
    (tensor/persistent!))
```

`tensor/map`, `tensor/filter` and `tensor/reduce` mean what `map`,
`filter` and `reduce` mean, but keep a tensor's shape and element type and
return a tensor, as `mapv` returns a vector beside `map`. `reduce` and
`transduce` also work on tensors directly.

Rust foundation:

```rust
pub enum DType {
    Bool,
    I8, I16, I32, I64, I128,
    U8, U16, U32, U64, U128,
    F16, BF16, F32, F64,
    F8E4M3, F8E5M2,
    Complex64, Complex128,
}

pub enum MemoryKind { Host, HostPinned, Device, Shared, Managed }
pub enum AddressSpace { Storage, Uniform, Workgroup, Private }

pub struct TensorDesc {
    pub dtype: DType,
    pub shape: Vec<usize>,
    pub strides: Vec<usize>,
    pub offset_bytes: usize,
    pub device: DeviceId,
    pub memory: MemoryKind,
}

pub struct Tensor {
    pub desc: TensorDesc,
    pub storage: Arc<BufferStorage>,
}

pub trait ComputeBackend: Send + Sync {
    fn capabilities(&self) -> DeviceCapabilities;
    fn allocate(&self, desc: &BufferDesc) -> Result<BufferHandle, ComputeError>;
    fn upload(&self, dst: &BufferHandle, src: Arc<[u8]>, dependencies: &[Event]) -> Result<Event, ComputeError>;
    fn dispatch(&self, kernel: &CompiledKernel, config: &DispatchConfig, args: &[KernelArg], dependencies: &[Event]) -> Result<Event, ComputeError>;
    fn download(&self, src: &BufferHandle, dependencies: &[Event]) -> Result<Readback, ComputeError>;
    fn wait(&self, event: &Event) -> Result<(), ComputeError>;
}
```
