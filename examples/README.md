# Examples

Each is a project: `cd` into it and `clorus run`, or `clorus build` for an
executable. The test suite runs each one (`tests/projects/`), but
`clojurust`, which fetches its crates from GitHub, and `gpui`, whose first
build takes about 25 minutes: the Demos workflow runs it headless, by hand.

| Example | What it shows |
|---|---|
| [`rust-interop`](rust-interop) | Calling a Rust crate of the project's own: functions, methods, `Option` and `Result`, `rust/try`, `:only`/`:rename`, inline Rust |
| [`async-demo`](async-demo) | Async Rust on smol called as it is: `async fn`s return Clorus futures, run at once; a stream of Rust values whose items keep their methods; one Rust value changed from many threads |
| [`serde`](serde) | serde's format crates called as they are, with no wrapper crate: Clorus data to JSON, TOML and RON and back, a round trip through each, and their parse errors |
| [`smol`](smol) | smol called as it is: the same Clojure code as the tokio demo on another runtime, plus `unblock` running a Clojure function on smol's thread pool, and a channel's receiver used both through its own methods (`.recv`, `.len`) and as a seq |
| [`pest`](pest) | pest called as it is: a grammar written in Clorus, compiled by `pest_meta` and run by `pest_vm`; a few lines of inline Rust (`rust/defn`) turn the borrowed parse tree into data, and plain Clojure evaluates it |
| [`gpui`](gpui) | gpui called as it is, the whole UI in Clorus: a checklist with a header, a progress bar and task rows built from plain functions over data, a hover style, and clicks toggling an atom so gpui renders again. `clorus run -- --headless` drives the same view through gpui's test context and clicks two rows |
| [`tokio`](tokio) | tokio called as it is, with no wrapper crate: timers, files, an `mpsc` channel destructured as `[tx rx]`, and a TCP server answering three clients, its bytes read into byte arrays |
| [`channels`](channels) | core.async: go blocks, `alts!`, a transducing pipeline |
| [`clojurust`](clojurust) | Another Clojure, written in Rust, used as a crate: a clojurust runtime evaluating Clojure source |
