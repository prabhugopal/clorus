# clojure.walk

This file defines a generic tree walker for Clojure data
structures.  It takes any data structure (list, vector, map, set,
seq), calls a function on every element, and uses the return value
of the function in place of the original.  This makes it fairly
easy to write recursive search-and-replace functions, as shown in
the examples.

Note: "walk" supports all Clojure data structures EXCEPT maps
created with sorted-map-by.  There is no (obvious) way to retrieve
the sorting function.

## `keywordize-keys`

*Function*

```clojure
(keywordize-keys m)
```

<pre class="docstring">Recursively transforms all map keys from strings to keywords.</pre>

## `macroexpand-all`

*Function*

```clojure
(macroexpand-all form)
```

<pre class="docstring">Recursively performs all possible macroexpansions in form.</pre>

## `postwalk`

*Function*

```clojure
(postwalk f form)
```

<pre class="docstring">Performs a depth-first, post-order traversal of form.  Calls f on
each sub-form, uses f's return value in place of the original.
Recognizes all Clojure data structures. Consumes seqs as with doall.</pre>

## `postwalk-demo`

*Function*

```clojure
(postwalk-demo form)
```

<pre class="docstring">Demonstrates the behavior of postwalk by printing each form as it is
walked.  Returns form.</pre>

## `postwalk-replace`

*Function*

```clojure
(postwalk-replace smap form)
```

<pre class="docstring">Recursively transforms form by replacing keys in smap with their
values.  Like clojure/replace but works on any data structure.  Does
replacement at the leaves of the tree first.</pre>

## `prewalk`

*Function*

```clojure
(prewalk f form)
```

<pre class="docstring">Like postwalk, but does pre-order traversal.</pre>

## `prewalk-demo`

*Function*

```clojure
(prewalk-demo form)
```

<pre class="docstring">Demonstrates the behavior of prewalk by printing each form as it is
walked.  Returns form.</pre>

## `prewalk-replace`

*Function*

```clojure
(prewalk-replace smap form)
```

<pre class="docstring">Recursively transforms form by replacing keys in smap with their
values.  Like clojure/replace but works on any data structure.  Does
replacement at the root of the tree first.</pre>

## `stringify-keys`

*Function*

```clojure
(stringify-keys m)
```

<pre class="docstring">Recursively transforms all map keys from keywords to strings.</pre>

## `walk`

*Function*

```clojure
(walk inner outer form)
```

<pre class="docstring">Traverses form, an arbitrary data structure.  inner and outer are
functions.  Applies inner to each element of form, building up a
data structure of the same type, then applies outer to the result.
Recognizes all Clojure data structures. Consumes seqs as with doall.</pre>

