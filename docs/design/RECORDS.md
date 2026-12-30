# Fast records

Records and types (`defrecord`, `deftype`) should cost about what a Rust
struct costs where the compiler knows their type, and keep every one of
Clojure's semantics everywhere else. This note says how, in two phases,
each measured before the next.

## Where the time goes today

`benchmarks/numeric`'s `vec3-records` runs 2,049× slower than Rust and
124× slower than Clojure. Split into its parts (1M or 10M iterations,
medians, Intel i7-8850H):

| Case | Clorus | Clojure |
|---|---:|---:|
| Three field reads, 10M times | 1,381 ms | 10 ms |
| Building records kept in a vector, 1M | 2,482 ms | 42 ms |
| Temporary records, only fields read, 1M | 2,538 ms | 1.4 ms |
| `v+` and `v*` between hinted functions, 1M | 5,023 ms | 18 ms |

A record is a hash map (`ClorusHashMap`) carrying its type's `TypeInfo`,
with its declared fields first, in order. That gives it all of a map's
behavior for free, and it is where the cost comes from:

- **Building one** (`->V3`) builds a temporary map of the arguments, then
  `clorus_new_instance` makes a keyword for each field, looks each up in
  the temporary map, checks its type, and copies the entries into a new
  map. About a dozen allocations, ~2.5 µs.
- **Reading a field** (`(.-x v)`) finds the type, the field's position by
  its keyword, and returns the field retained; hinted code then unboxes
  and releases it. ~46 ns.
- The JVM removes a temporary record altogether (escape analysis), which
  is the 1.4 ms.

## The constraint

The map code hands out values *borrowed*: `lookup`, `entries_iter` and
what is built on them (equality, hashing, printing, `seq`, `reduce-kv`)
return pointers into the map, valid while the map lives. A field stored
as a raw double has no `Value` to point to. Storing primitive fields raw
therefore changes ownership across the whole map module, so it is the
second phase, done only if the first leaves too much on the table.

## Phase 1: the same representation, built and read directly (done)

No change to what a record is; the work it does goes away.

- **A positional constructor.** `->R` calls `clorus_new_record(prototype,
  values...)`, which builds the record's map directly: the field keywords
  are the type's, interned once (`TypeInfo::field_keywords`), and the
  values are taken as they are, already converted by `->R`'s hinted
  parameters. No temporary map, no keyword made, no lookup. A type of more
  fields than an array map holds, and `map->R`, keep the old path.
- **Hinted field reads.** Where the compiler knows a value is an `R`, it
  knows the field's position and type from the `defrecord` it compiled
  (`codegen/records.rs`). It knows this from a `^R` hint on a parameter or
  a `let` local, or from a `let` or `loop` local bound to `(->R ...)`.
  `(.-x v)` of a `^double` or `^long` field is then
  `clorus_record_double(v, var, index, &out)` (or `_long`): one check
  that `v` is an `R`, then the field's raw value. No keyword, no retain,
  no box. A value that is not an `R` raises Clojure's error for a wrong
  hint (`:cast`; `nil` raises `:nil`), as `tests/language/
  test-record-hinted-fields.clrs` checks against Clojure.
- **The type, without a var read.** The reader takes the var holding the
  prototype, not its value, and reads its root directly. A record's or
  type's prototype is permanent, as a class lives as long as the program,
  so the root needs no lock and no retain. Redefining a record makes
  code compiled before read the new definition's instances, where
  Clojure's would refuse them as instances of another class: only more
  lenient, and only after a redefinition.

### Measured

| Case | Before | Phase 1 | Clojure |
|---|---:|---:|---:|
| Three field reads, 10M times | 1,381 ms | 309 ms | 10 ms |
| Building records kept in a vector, 1M | 2,482 ms | 415 ms | 42 ms |
| Temporary records, only fields read, 1M | 2,538 ms | 335 ms | 1.4 ms |
| `v+` and `v*` between hinted functions, 1M | 5,023 ms | 645 ms | 18 ms |
| `vec3-records` (built executable) | 21,886 ms | 2,007 ms | 270 ms |

Most of `vec3-records`' gain is not from records: `mapv` (and `map`) of
two collections rebuilt its list of collections with `concat` at every
element, about 9 µs each. They now have Clojure's own arities for two
and three collections (275 ms for 1M items, from 9,227 ms).

What remains is allocation. Building a record allocates a box per
primitive field, the entry array, the map and its value (all freed again
later); a field read is a call of about 10 ns. That is Phase 2's to
remove.

## Phase 2: a record of its own layout (done)

Profiling `vec3-records` after phase 1 (8 s of the built executable, by
where the time is spent):

| Work | Share |
|---|---:|
| Releasing and freeing (a record's map, its entries, its boxed doubles) | 41% |
| Building records (entry array, boxed fields, the map) | 17% |
| The system allocator | 13% |
| Walking vectors as seqs in `mapv` | 11% |
| Field reads (instance check, the type's var) | 10% |
| Closure and function calls | 5% |

So the record itself has to get smaller: one allocation, no boxed fields.

### The layout

A `defrecord`'s instance is a value of its own tag, `Record`, whose data
is one block:

```rust
#[repr(C)]
struct Record {
    info: *const TypeInfo,  // its type, which lives as long as the program
    extra: *mut Value,      // null, or a map of the keys assoc added
    len: u32,               // its declared fields
    fields: [u64; len],     // a ^double or ^long field's bits; else a value, owned
}
```

Building one is two allocations: the value's box, from the value heap,
and the block. Freeing it releases its object fields and `extra`, and
frees the block. The type's `TypeInfo` is kept for the program's life
when the record is defined (a class lives as long as the program), so a
record holds a plain pointer to it, with no count to change.

`deftype` instances, `reify` objects and records built by `map->R` keep
the map representation for now; every operation below accepts both.

### What it does itself, and what it hands to the map form

A record's *map form* is the phase 1 representation of the same record:
a map carrying its type, its fields first, then its extra keys. The two
are equal, hash alike and print alike. A record does these itself, the
operations hot code uses:

- build (`->R`), free, count. Where the compiler knows the record's type
  and each primitive field's value is a number, `->R` passes the fields
  raw (`clorus_record_from_slots`), none of them boxed; otherwise the
  runtime converts and checks them (`clorus_new_record`);
- read a field: hinted (`(.-x v)`, compiled inline: a tag check, a type
  check, a load) or by keyword (`(:x v)`, `get`, destructuring);
- `assoc` of a field (a new record) or of another key (into `extra`);
- `contains?`, and `with-meta` (a copy sharing its field values);
- `=` of two records of one type: field by field (a `^double` field
  compares as `==` does, so `##NaN` fields are unequal and `0.0` equals
  `-0.0`, as in Clojure), then their extra keys;
- `dissoc`: of a field, its map form's (a plain map, as Clojure's); of
  another key, or one it lacks, a new record.

Everything else (`seq`, `=` against a map, `hash`, printing, `conj`,
`reduce-kv`, `keys`, protocols' type checks, passing it to Rust as a map)
works on its map form: made, used and released, which costs what every
record cost before. The runtime's map entry points accept a `Record` by
making its map form, so no caller needs to know about it.

### Where the runtime checks for maps

There are ~55 tag checks in the runtime. Each is one of:

- **A record's own handling:** `type_of` (its `ValueType`), `type_info`
  (protocols, `instance?`, `record?`, `class`), printing, hashing,
  equality, invoking (records are not functions), `map?`, the bridge's
  kind of value.
- **Plain maps only:** options, metadata, bindings, trace payloads, the
  reader's options. These reject a record as they do today.
- **Making plain maps:** unaffected.

`tests/language` and the parity suite already check what must not change
(below); `tests/language/test-record-layout.clrs` (49 cases, each checked
on Clojure 1.12) mixes the two forms: `=` and `hash` of a record against
its map form, `assoc`/`dissoc` chains, `merge`, `into`, `reduce-kv`,
`seq` order, metadata, protocols, more than eight fields, records as map
keys and set members.

### A hinted field read, compiled

`(.-x v)` of a `^double` field of a `v` known to be a `V3` is a check that
`v` is a boxed value tagged `Record`, whose type is the `V3` this code was
compiled against, then a load of the field at its fixed offset
(`RECORD_FIELDS_OFFSET + 8 * index`). The type is looked up once, through
the var holding `V3`'s prototype, and kept in a global of its own. Any
other value (a record kept as a map, another type, `nil`) takes the
runtime's path, which reads the field or raises the cast error a wrong
hint gives in Clojure. A `V3` defined again is another type, as a class
redefined is in Clojure: code compiled before reads its instances through
the runtime.

### Measured

The built executable, median of five runs; the JVM is Clojure 1.12:

| | Phase 1 | Phase 2 | Clojure |
|---|---:|---:|---:|
| `vec3-records` | 2,007 ms | 912 ms | 301 ms |
| Three field reads, 10M | 309 ms | 56 ms | 10 ms |
| Building 1M records kept | 415 ms | 171 ms | 42 ms |
| 1M temporary records | 335 ms | 92 ms | 1.4 ms |
| 1M `v+`/`v*` calls | 645 ms | 185 ms | 18 ms |

What remains is allocating and freeing (two allocations a record, one of
them from the system allocator), `mapv` walking vectors as seqs, and the
calls through closures; the JVM removes temporaries altogether. Those are
the next steps (below).

## Later, separately

- **Allocating small values faster** (done): a record's block comes from
  the runtime's own heap (`crates/clorus-runtime/src/blocks.rs`), one
  per-thread heap per size class from 24 to 256 bytes, which value boxes
  already used for 24 bytes.
- **`mapv` over vectors** (done): `mapv` of two or three vectors walks
  them by index, with no seq made for each item.

After both, `vec3-records` takes 512 ms (built), from 912 ms after phase 2.
What remains is releasing values (atomic counts), looking up the per-thread
heap (a function call on macOS), and closure calls; the JVM still removes
temporary records altogether, which records passed by value and virtual
records (below) address.

- **Records passed by value** between hinted functions: a `^R` argument
  as its fields in registers, built only where the callee lets it escape,
  so `identical?` still answers as Clojure's does. Never for `deftype`s
  with mutable fields.
- **Virtual records** (done for `let`): a record bound by `let` whose
  fields are only read is never built; its fields are locals (PyPy's
  virtual objects, the JVM's scalar replacement, decided at compile time).
  It applies when the `let` binds `(->R args...)` of a `defrecord` whose
  fields are all `^double` or `^long`, each argument a number its field
  takes, and the rest of the `let` uses the name only as `(.-field name)`.
  Any other use (passed on, returned, `(:x v)`, `=`, captured by a
  closure, the name bound again) builds the record as before, so what a
  program sees cannot change. 1M temporary records: 46 ms before, 1.3 ms
  after (Clojure 1.4 ms). `tests/language/test-virtual-records.clrs`
  checks both paths against Clojure; a codegen test checks the record is
  not built.

  The analysis only decides where this pays. What keeps it correct is
  that a virtual record still has a value's slot, null until something
  needs the record itself: a use as a value, a closure or `go` block
  capturing it (a `go` block is an ordinary call to the analysis, so its
  field reads count as field reads), a call of it, `set!`. That builds it
  from its fields, once, into the slot, which the `let` releases; the
  release is tested for null in place, so where nothing builds the record
  it folds away. Field reads keep reading the fields, which a record's
  never change.
- **Records kept as fields across a `loop`** (done): a loop binding to a
  record that every `recur` passes another of, made by a constructor or
  an inlined function, keeps it as its fields from one iteration to the
  next:

  ```clojure
  (loop [i 0 pos (->V3 0 0 0) vel (->V3 1 0 0)]
    (if (< i n)
      (recur (inc i) (v+ pos (v* vel dt)) (v+ vel g))
      pos))
  ```

  builds one record, `pos` where the loop ends: 1M steps take 6.3 ms,
  against 113 ms before and 52 ms on Clojure. The binding's value's slot
  is null while the record is its fields; a `recur` may pass a value
  instead (a replaced `v+`'s result), which the slot then holds. So a
  field read tests the slot first: the field while it is null, else the
  value, read and checked as any value is, where Clojure reads it. A
  `recur`'s new fields wait in their own slots until every argument is
  computed, since a later argument may read the current ones. Any use
  that needs the record builds it, once (`materialize`), as for a `let`.
  `tests/language/test-loop-records.clrs` checks 16 cases against Clojure
  1.12 (closures and `go` blocks capturing it, replaced functions, a
  throw after it is built, nested loops); a codegen test checks that with
  no var replaced the loop builds only the record it returns.
- **Functions that build records, inlined** (done): `(v+ v (v* g dt))`,
  where `v+` and `v*` each return `(->V3 ...)` of arithmetic on their
  parameters' fields, computes `v*`'s result as three doubles and gives
  them to `v+` directly (`crates/clorus-codegen/src/codegen/inlining.rs`).
  A function qualifies with one fixed arity, no return hint, parameters
  `^long`, `^double` or `^R` (a record whose fields are all primitive),
  and a body of at most 48 expressions that is `(->R ...)` of numbers,
  those parameters, their fields and the operators the compiler inlines;
  it is inlined only where a record it is passed is made by a constructor
  or another such call, in the namespace it was defined in, two calls
  deep at most.

  A call keeps the meaning of a call through a var. Its arguments are
  evaluated in order, then its var's direct-call flag is tested, each
  call's separately (as for any direct call). The four cases of
  `(v+ v (v* g dt))`:

  | `v*` | `v+` | What runs |
  |---|---|---|
  | unchanged | unchanged | both inline; `v*`'s record stays three doubles |
  | unchanged | replaced | `v*`'s record built once, from its fields, and passed to the replacement |
  | replaced | unchanged | whatever the replacement returned, checked where `v+` reads a field |
  | replaced | replaced | both called through their vars |

  The paths are compiled apart: what follows a call whose var was
  unchanged sees the record as fields, never merged into a value first.
  A `^V3` hint is therefore never a type check at a call: a replacement
  `v*` returning something else, given to a replacement `v+` that ignores
  it, works, as in Clojure. `tests/language/test-inlined-records.clrs`
  checks the four cases against Clojure 1.12; a codegen test checks that
  the path where neither var changed builds only the result.

  One difference from Clojure: an error raised inside an inlined body
  (reading a field of what a replacement returned) names the caller in
  its trace, not the inlined function. Passing a record's fields in a
  call, rather than inlining it, waits until the compiler can prove the
  argument is already a record, so no error comes earlier than Clojure's.

## What must not change

Checked against Clojure 1.12, in `tests/language` and the parity suite:
`=` and `hash` (a record is not equal to a map with the same entries),
`assoc` of a field and of another key, `dissoc` of a field (a map, not a
record), `seq`, `count`, `keys`, `get` with a default, destructuring,
`reduce-kv`, `into`, printing (`#user.V3{:x 1.0, ...}`), metadata,
`instance?`, protocols and `extend`, a primitive field converting what
it is given (`(->V3 1 2 3)` holds doubles) and refusing what it cannot
convert, and `map->R` keeping extra keys.
