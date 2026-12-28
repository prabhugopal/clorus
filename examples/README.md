# Examples

Each is a project: `cd` into it and `clorus run`, or `clorus build` for an
executable. The test suite runs each one (`tests/projects/`), but
`clojurust`, which fetches its crates from GitHub.

| Example | What it shows |
|---|---|
| [`rust-interop`](rust-interop) | Calling a Rust crate of the project's own: functions, methods, `Option` and `Result`, `rust/try`, `:only`/`:rename`, inline Rust |
| [`async-demo`](async-demo) | Async Rust on smol called as it is: `async fn`s return Clorus futures, run at once; one Rust value changed from many threads |
| [`tokio`](tokio) | tokio called as it is, with no wrapper crate: timers, files, an `mpsc` channel destructured as `[tx rx]`, and a TCP server answering three clients, its bytes read into byte arrays |
| [`channels`](channels) | core.async: go blocks, `alts!`, a transducing pipeline |
| [`clojurust`](clojurust) | Another Clojure, written in Rust, used as a crate: a clojurust runtime evaluating Clojure source |
