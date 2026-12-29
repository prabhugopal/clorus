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

## Phase 2, if measured worthwhile: primitive fields stored raw

A record keeps its `^double` and `^long` fields as raw 8-byte values in a
fixed block after its header, in declared order: one allocation for the
whole record, and a hinted read is a load at a known offset that LLVM can
keep in a register. Map operations then need a map to borrow from: the
record builds one the first time something asks for it (`get` by a
keyword in generic code, `seq`, `=`, `hash`, printing) and keeps it, as
`OnceLock`, for the record's life. Code that knows the type never builds
it; code that does not pays once per record what it pays today.

## Later, separately

- **Records passed by value** between hinted functions: a `^R` argument
  as its fields in registers, built only where the callee lets it escape,
  so `identical?` still answers as Clojure's does. Never for `deftype`s
  with mutable fields.
- **Virtual records**: a record bound in a `let` or `loop` whose fields
  are only read is never built; its fields are locals (PyPy's virtual
  objects, decided at compile time).

## What must not change

Checked against Clojure 1.12, in `tests/language` and the parity suite:
`=` and `hash` (a record is not equal to a map with the same entries),
`assoc` of a field and of another key, `dissoc` of a field (a map, not a
record), `seq`, `count`, `keys`, `get` with a default, destructuring,
`reduce-kv`, `into`, printing (`#user.V3{:x 1.0, ...}`), metadata,
`instance?`, protocols and `extend`, a primitive field converting what
it is given (`(->V3 1 2 3)` holds doubles) and refusing what it cannot
convert, and `map->R` keeping extra keys.
