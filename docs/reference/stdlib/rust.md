# rust

Rust interop's forms besides calls (see docs/RUST_INTEROP.md). Loaded
with clojure.core, so `rust/try` needs no require.

## `defn`

*Macro*

```clojure
(defn fname & forms)
```

<pre class="docstring">A function written in Rust, called as any Clojure function is: an
escape hatch, for what has no Clojure spelling.

  (rust/defn mean ^f64 [^"Vec&lt;f64&gt;" xs]
    "xs.iter().sum::&lt;f64&gt;() / xs.len() as f64")

Each parameter's Rust type is its hint: a symbol (^f64, ^String), or a
string for what a symbol cannot spell (^"Vec&lt;f64&gt;", ^"&amp;str"). The
return type is the hint on the vector (or the name); without one, the
function returns nothing, which is nil. The body is a string of Rust: its
macros (format!, vec!), use declarations and helper items work in it, and
the project's Rust dependencies are there by their paths. Values convert
as any Rust function's do; an Err is thrown, as from any Rust call.</pre>

## `try`

*Macro*

```clojure
(try call)
```

<pre class="docstring">The Result of a Rust call, as data: {:ok value} when it returns Ok, and
{:err error} when it returns Err, error being the Rust error itself (a
string, a Clojure value it converts to, or a handle printing as its
Display). The call's arguments are evaluated first, and an error of
theirs, or any error that is no Err of Rust's, is thrown as ever.</pre>

