# clojure.edn

Reading edn, Clojure's data notation without its code. Reading runs no
code but the tag readers given.

## `read`

*Function*

```clojure
(read)
(read stream)
(read opts stream)
```

<pre class="docstring">The next form of stream (a reader, *in* by default), as edn data; it
reads more of stream while a form is unfinished. opts as read-string's,
but at the end of stream reading gives the :eof option's value, else an
error.</pre>

## `read-string`

*Function*

```clojure
(read-string s)
(read-string opts s)
```

<pre class="docstring">The first form of the string s, as edn data; nil for nil or for text
with no form. opts: :eof (what reading no form gives), :readers (tag
symbol -&gt; function) and :default (called with the tag and the value for
a tag :readers has no function for; else such a tag is an error).</pre>

