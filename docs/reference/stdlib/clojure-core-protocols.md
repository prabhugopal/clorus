# clojure.core.protocols

The protocols clojure.datafy calls, Datafiable and Navigable, extended
by type or by metadata.

## `Datafiable`

*Var*

## `Navigable`

*Var*

## `datafy`

*Function*

```clojure
(datafy o)
```

<pre class="docstring">return a representation of o as data (default identity)</pre>

## `nav`

*Function*

```clojure
(nav coll k v)
```

<pre class="docstring">return (possibly transformed) v in the context of coll and k (a key/index or nil),
defaults to returning v.</pre>

