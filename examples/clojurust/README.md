# clojurust from Clorus

[clojurust](https://github.com/csm/clojurust) is a Clojure written in Rust.
Here Clorus uses it as it uses any Rust crate: no bindings, no wrapper crate.
The program makes a clojurust runtime, evaluates Clojure source in it, and
prints what clojurust returns.

```
clorus run
```

```
(+ 1 2) => 3
(map inc [1 2 3]) => (2 3 4)
(reduce + (range 10)) => 45
(str "hello from " "clojurust") => "hello from clojurust"
(defn sq [x] (* x x)) => #'user/sq
(sq 12) => 144
(throw (ex-info "boom" {:at :cljrs})) => error: Unhandled exception: #error {:cause "boom", ...}
```

The first run fetches clojurust from GitHub and compiles it, its Cranelift
JIT included, which takes a few minutes; later runs reuse that build. The
test suite does not run this example, as it needs the network.

## Two memory managers

Clorus counts references: a value is freed when its last reference goes.
clojurust has a tracing garbage collector of its own (`cljrs-gc`), which
frees what it cannot reach from its roots. Each manages its own values; the
runtime and environment here are Rust values Clorus holds by handle.

A clojurust value is not a root its collector knows of just because Clorus
holds it, so this program turns each result into a string (`str`) at once,
leaving Clorus nothing of clojurust's to keep. A program that keeps
clojurust values would root them in clojurust's collector while Clorus holds
them, as Rust code embedding a garbage-collected runtime does.
