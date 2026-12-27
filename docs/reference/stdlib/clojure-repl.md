# clojure.repl

Tools for the REPL: the documentation and source of what is loaded, the
names in a namespace, and searches across all of them.

## `apropos`

*Function*

```clojure
(apropos str-or-pattern)
```

<pre class="docstring">The sorted namespace-qualified names of the public vars, in every loaded
namespace, whose names contain str-or-pattern, a string (or match it, a
regular expression).</pre>

## `dir`

*Macro*

```clojure
(dir nsname)
```

<pre class="docstring">Prints the sorted names of the public vars of the namespace nsname names
(or an alias in the current namespace), one per line.</pre>

## `dir-fn`

*Function*

```clojure
(dir-fn ns)
```

<pre class="docstring">The sorted names of the public vars of the namespace ns, a symbol (or an
alias in the current namespace) or a namespace.</pre>

## `doc`

*Macro*

```clojure
(doc name)
```

<pre class="docstring">Prints the documentation of the var, namespace or special form name
names: its name, parameter lists and docstring. Nothing when it names
none of them.</pre>

## `find-doc`

*Function*

```clojure
(find-doc re-string-or-pattern)
```

<pre class="docstring">Prints the documentation of every var in a loaded namespace, namespace and
special form whose docstring or name has a match for re-string-or-pattern.</pre>

## `root-cause`

*Function*

```clojure
(root-cause t)
```

<pre class="docstring">The exception at the end of t's chain of causes: t itself when it has no
cause.</pre>

## `source`

*Macro*

```clojure
(source n)
```

<pre class="docstring">Prints the source of the function, macro or other var n names, when its
source file is found.</pre>

## `source-fn`

*Function*

```clojure
(source-fn x)
```

<pre class="docstring">The text of the form that defined the var x (a symbol) names, as it is in
its source file; nil when it has no place (a var made at run time) or the
file is not where the program loaded it from.</pre>

