# clojure.set

Set operations such as union/intersection.

## `difference`

*Function*

```clojure
(difference s1)
(difference s1 s2)
(difference s1 s2 & sets)
```

<pre class="docstring">Return a set that is the first set without elements of the remaining sets</pre>

## `index`

*Function*

```clojure
(index xrel ks)
```

<pre class="docstring">Returns a map of the distinct values of ks in the xrel mapped to a
set of the maps in xrel with the corresponding values of ks.</pre>

## `intersection`

*Function*

```clojure
(intersection s1)
(intersection s1 s2)
(intersection s1 s2 & sets)
```

<pre class="docstring">Return a set that is the intersection of the input sets</pre>

## `join`

*Function*

```clojure
(join xrel yrel)
(join xrel yrel km)
```

<pre class="docstring">When passed 2 rels, returns the rel corresponding to the natural
join. When passed an additional keymap, joins on the corresponding
keys.</pre>

## `map-invert`

*Function*

```clojure
(map-invert m)
```

<pre class="docstring">Returns the map with the vals mapped to the keys.</pre>

## `project`

*Function*

```clojure
(project xrel ks)
```

<pre class="docstring">Returns a rel of the elements of xrel with only the keys in ks</pre>

## `rename`

*Function*

```clojure
(rename xrel kmap)
```

<pre class="docstring">Returns a rel of the maps in xrel with the keys in kmap renamed to the vals in kmap</pre>

## `rename-keys`

*Function*

```clojure
(rename-keys map kmap)
```

<pre class="docstring">Returns the map with the keys in kmap renamed to the vals in kmap</pre>

## `select`

*Function*

```clojure
(select pred xset)
```

<pre class="docstring">Returns a set of the elements for which pred is true</pre>

## `subset?`

*Function*

```clojure
(subset? set1 set2)
```

<pre class="docstring">Is set1 a subset of set2?</pre>

## `superset?`

*Function*

```clojure
(superset? set1 set2)
```

<pre class="docstring">Is set1 a superset of set2?</pre>

## `union`

*Function*

```clojure
(union)
(union s1)
(union s1 s2)
(union s1 s2 & sets)
```

<pre class="docstring">Return a set that is the union of the input sets</pre>

