# Numeric benchmarks

The programs in `benchmarks/numeric` measure how close numeric Clorus code
comes to Rust: the bar for the compute work in
[`design/COMPUTE.md`](../design/COMPUTE.md) is that type-hinted numeric
code runs within 3× of Rust. Run them with `scripts/bench/numeric.sh`.

| Benchmark | What it exercises |
|---|---|
| `nbody` | Five bodies in one flat `double-array`, a million steps: `aget`/`aset`, `Math/sqrt`, `^:const` sizes |
| `spectral-norm` | A 1,000-element spectral norm: calls between `^long`/`^double` functions, bit shifts |
| `mandelbrot` | A 1,000 × 1,000 grid, at most 50 iterations a point: `loop` locals of doubles |
| `fannkuch` | Fannkuch-redux of 10: `long-array` permutations, `even?` |
| `matmul` | Two 300 × 300 matrices of doubles multiplied, flat arrays |
| `vec3-records` | 100,000 particles moved ten times: a `defrecord` of three `^double` fields, `mapv` |

The same source (`src/main.clrs`) runs on Clorus and, copied to
`main.clj`, on Clojure; `rust/src/main.rs` computes the same results with
the same algorithms and data layouts. Each program runs each benchmark
three times to warm up and five times measured, and reports the median;
the script checks every result against Rust's.

## Baseline (2026-12-29)

macOS 15.8 on an Intel Core i7-8850H; Clorus at main 012892c, Rust 1.100
(release), Clojure 1.12.6 on Java 27.

| Benchmark | Clorus (JIT) | Clorus (built) | Rust | Clojure | Built / Rust |
|---|---:|---:|---:|---:|---:|
| nbody | 12,534 ms | 11,780 ms | 64 ms | 103 ms | 183× |
| spectral-norm | 2,652 ms | 2,559 ms | 42 ms | 384 ms | 60× |
| mandelbrot | 83 ms | 82 ms | 83 ms | 84 ms | 1.0× |
| fannkuch | 688 ms | 550 ms | 198 ms | 314 ms | 2.8× |
| matmul | 517 ms | 503 ms | 8 ms | 48 ms | 60× |
| vec3-records | 22,016 ms | 24,206 ms | 12 ms | 176 ms | 2,092× |

Only mandelbrot, where every value is a `loop` local, was at Rust's speed.
The rest fell off the unboxed path where Clojure stays on it:

- **nbody:** `^:const` vars were read as vars, so the arithmetic on them
  was boxed; `Math/sqrt` was a boxed function call.
- **spectral-norm:** `bit-shift-right` was a boxed function call.
- **matmul:** `aset` returns the value it stores; inside a `let` whose
  value nothing used, that double was boxed and freed on every iteration.
- **fannkuch:** `even?` was a boxed call.
- **vec3-records:** record fields are stored boxed, reading `(.-x v)`
  looks the field up by name, and every record built also builds a map.

## After keeping numeric code unboxed (2026-12-29)

The same machine, on the change that compiles `^:const` values into the
code reading them, `Math`/`clojure.math` and the integer and bit
operations inline, makes no value where nothing uses one, and casts an
array local once:

| Benchmark | Clorus (JIT) | Clorus (built) | Rust | Clojure | Built / Rust |
|---|---:|---:|---:|---:|---:|
| nbody | 164 ms | 134 ms | 60 ms | 97 ms | 2.2× |
| spectral-norm | 357 ms | 291 ms | 46 ms | 342 ms | 6.4× |
| mandelbrot | 83 ms | 81 ms | 82 ms | 76 ms | 1.0× |
| fannkuch | 322 ms | 259 ms | 190 ms | 323 ms | 1.4× |
| matmul | 85 ms | 67 ms | 7 ms | 53 ms | 9.1× |
| vec3-records | 22,715 ms | 21,886 ms | 11 ms | 176 ms | 2,049× |

nbody, mandelbrot and fannkuch are within the 3× bar. What's left:

- **matmul and spectral-norm:** every long operation checks for overflow,
  every array index is converted from a long to an int and back, and the
  JIT runs fewer optimizations than Rust's compiler (no loop
  vectorization).
- **vec3-records:** unchanged: records are the next step. A record whose
  fields are only read where it's bound should not be built at all; one
  that is built should hold its `^double` fields unboxed, without a map.

## Records, phase 1

After building records directly and reading hinted fields raw, and giving
`map`/`mapv` Clojure's arities for two and three collections
(`docs/design/RECORDS.md`):

| Benchmark | Clorus (JIT) | Clorus (built) | Rust | Clojure | Built / Rust |
|---|---:|---:|---:|---:|---:|
| vec3-records | 2,005 ms | 2,007 ms | 11 ms | 270 ms | 186× |

10.9× faster than before. Most of the gain came from `mapv` of two
collections, which took about 9 µs per item. The rest is allocation: each
record still boxes its `^double` fields and allocates its map, which the
next phase of `RECORDS.md` removes.

## Records, phase 2

After giving `defrecord` instances their own layout, their primitive
fields raw, building them from raw fields and reading hinted fields
inline (`docs/design/RECORDS.md`):

| Benchmark | Clorus (JIT) | Clorus (built) | Rust | Clojure | Built / Rust |
|---|---:|---:|---:|---:|---:|
| vec3-records | 903 ms | 912 ms | 11 ms | 301 ms | 81× |

2.2× faster than phase 1, 24× faster than before the records work. Still
3× slower than Clojure: allocating and freeing each record, `mapv`
walking vectors as seqs, and closure calls remain, and the JVM removes
temporary records altogether.

## Small blocks and `mapv` over vectors

After giving record blocks (and value boxes, as before) the runtime's own
per-size heaps, and walking vectors by index in `mapv` of two or three
collections:

| Benchmark | Clorus (JIT) | Clorus (built) | Rust | Clojure | Built / Rust |
|---|---:|---:|---:|---:|---:|
| vec3-records | 507 ms | 512 ms | 13 ms | 319 ms | 39× |

1.8× faster than phase 2 of records; 1.6× slower than Clojure. The other
benchmarks are unchanged.
