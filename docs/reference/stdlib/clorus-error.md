# clorus.error

The kind of error an error is, as a keyword, for code that reports or
dispatches on errors.

## `kind`

*Function*

```clojure
(kind e)
```

<pre class="docstring">The kind of error e is: :cast, :arity, :index, :arithmetic,
:illegal-argument, :illegal-state, :unsupported, :nil, :io, :assertion,
:runtime, :execution, :exception, :error or :throwable. nil for an
ex-info, and for anything that is not an exception.</pre>

