# Lazy sequences

## Decision

Clorus has one sequence model, Clojure's. A lazy sequence is a native
runtime value, realized one cell at a time and cached.

## Runtime representation

`ValueTag::LazySeq`'s payload is a heap-owned cell containing:

```text
state: unforced | forcing(thread-id) | realized
thunk: Function value                 ; retained until realization
realized: nil | canonical List | SeqNode ; retained after realization
```

The thunk is a zero-arity Clorus function. On forcing it returns either `nil`
or a Clorus sequenceable value. Vectors, maps, and sets are normalized through
`seq` once and cached as the canonical list representation. Other values are a
language exception. A native `SeqNode { head, tail: Value }` represents the
other sequence shape: its tail is `nil`, a finite `List`, another `SeqNode`, or
a `LazySeq`. It owns both references without forcing the tail. This preserves
the compact persistent-list implementation while allowing an incrementally
produced sequence to be genuinely unbounded.

Forcing is synchronized. A different thread waits for the current realization
and observes its cached result; a recursive attempt by the owning thread is a
language exception, not a deadlock or undefined behavior. Successful forcing
is memoized; the thunk is released exactly once after the realized value has
been stored. Exception results are not cached as successful realization, so a
later traversal may retry.

## Public protocol boundary

`lazy-seq` is a compiler-recognized core form. It compiles its body into a
capturing zero-arity closure; it is not a source-level function, because a
function would evaluate its arguments eagerly. `seq` is the forcing boundary.
Its result is either `nil` or a non-empty canonical sequence value. Core
traversal is then expressed through these operations:

| Operation | Lazy behavior |
|---|---|
| `seq` | Forces at most one cell; returns `nil`, a list, or a sequence step. |
| `first` | Calls `seq`; returns the head or `nil`. |
| `rest` | Calls `seq`; returns the tail or empty list. |
| `next` | Calls `rest`, then `seq`. |
| `seq?` | True for realized list cells and native lazy sequence values. |
| `count`, `nth`, `last` | Force the cell, then operate on its cached canonical sequence. `count` uses a value-returning runtime boundary so force errors propagate rather than becoming zero. |

Display traversal is bounded to 64 elements and prints `...` when a remaining
tail might continue; it never forces an additional tail merely to decide that.
Equality and hashing do not use that display bound: they remain exact,
structural, and stack-safe across vectors, lists, `SeqNode`, and `LazySeq`.
Consequently, comparing or hashing distinct unbounded sequences has Clojure's
natural non-termination behavior, while comparing the same value uses identity
as a fast path.

`empty?` calls `seq` for sequence values, realizing at most the first cell. It
continues to use `count` for finite counted collections.

## Tests

`tests/stdlib/test-native-lazy-seq.clrs`, `test-lazy-functions.clrs` and
`test-core-lazy-consumers.clrs`, on both engines: memoization, how much each
core function realizes (checked against Clojure's), normalization, errors
in a thunk, unbounded producers, and releasing realized and unrealized
cells.
