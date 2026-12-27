# clojure.template

An expression as a template of symbols, filled in with values.
clojure.test's are uses it.

## `apply-template`

*Function*

```clojure
(apply-template argv expr values)
```

<pre class="docstring">expr, each symbol of argv in it replaced by the value at the same index
of values.</pre>

## `do-template`

*Macro*

```clojure
(do-template argv expr & values)
```

<pre class="docstring">expr, as apply-template fills it, once for each group of (count argv)
values, in a do.</pre>

