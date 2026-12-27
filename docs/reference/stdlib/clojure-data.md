# clojure.data

Non-core data functions.

## `Diff`

*Var*

<pre class="docstring">Implementation detail. Subject to change.</pre>

## `EqualityPartition`

*Var*

<pre class="docstring">Implementation detail. Subject to change.</pre>

## `diff`

*Function*

```clojure
(diff a b)
```

<pre class="docstring">Recursively compares a and b, returning a tuple of
[things-only-in-a things-only-in-b things-in-both].
Comparison rules:

* For equal a and b, return [nil nil a].
* Maps are subdiffed where keys match and values differ.
* Sets are never subdiffed.
* All sequential things are treated as associative collections
  by their indexes, with results returned as vectors.
* Everything else (including strings!) is treated as
  an atom and compared for equality.</pre>

## `diff-similar`

*Function*

```clojure
(diff-similar a b)
```

<pre class="docstring">Implementation detail. Subject to change.</pre>

## `equality-partition`

*Function*

```clojure
(equality-partition x)
```

<pre class="docstring">Implementation detail. Subject to change.</pre>

