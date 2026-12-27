# clojure.java.io

Files, and the readers and writers of them.

## `as-file`

*Function*

```clojure
(as-file x)
```

<pre class="docstring">x as a file: the file a string names, a file as is; nil for nil.</pre>

## `as-relative-path`

*Function*

```clojure
(as-relative-path x)
```

<pre class="docstring">The path of x, a string or a file, which must be relative.</pre>

## `copy`

*Function*

```clojure
(copy input output & opts)
```

<pre class="docstring">Copies input (a string, a reader, or a file) to output (a writer, or
a file, which is replaced).</pre>

## `delete-file`

*Function*

```clojure
(delete-file f & [silently])
```

<pre class="docstring">Deletes the file f; an error when it cannot, unless silently is true,
when it gives silently.</pre>

## `file`

*Function*

```clojure
(file arg)
(file parent child)
(file parent child & more)
```

<pre class="docstring">The file arg names (a string or a file); with more, the file each
further (relative) path names inside the one before.</pre>

## `make-parents`

*Function*

```clojure
(make-parents f & more)
```

<pre class="docstring">Makes the directories the file f (with more, as file) is in; true
when it made them.</pre>

## `reader`

*Function*

```clojure
(reader x & opts)
```

<pre class="docstring">A reader of x: a reader as is, else the file x names (a string or a
file), opened. Text is UTF-8; opts such as :encoding are accepted.</pre>

## `writer`

*Function*

```clojure
(writer x & opts)
```

<pre class="docstring">A writer to x: a writer as is, else the file x names (a string or a
file), opened from its start, or at its end with :append true.</pre>

