# Examples

Each is a project: `cd` into it and `clorus run`, or `clorus build` for an
executable. The first seven are Clojure alone, as real Clojure runs them;
`field-lab` is Clorus alone, with no Rust of its own; the rest call Rust.
The test suite runs each one (`tests/projects/`), but
`clojurust`, which fetches its crates from GitHub, and `gpui` and `snake`,
whose first builds take about 25 minutes each: the Demos workflow runs them
headless, by hand.

| Example | What it shows |
|---|---|
| [`hello`](hello) | The smallest program: `-main` and its command-line arguments, run and built into an executable |
| [`data`](data) | Clojure's data on a table of orders: immutable collections, destructuring, threading macros, `group-by`, lazy sequences, transducers, sets and strings |
| [`records`](records) | `defrecord` and `defprotocol`, a protocol extended to strings, `reify`, multimethods and hierarchies; a record is a map too |
| [`concurrency`](concurrency) | Without locks: atoms and watches, refs in transactions, agents, futures, promises, delays and `pmap` |
| [`macros`](macros) | Code as data: macros with syntax-quote and generated names, `macroexpand-1`; errors carrying data through `try`, `catch` and `finally` |
| [`word-count`](word-count) | A small command-line tool: the most common words in a file, with `clojure.java.io`, `clojure.string` and `frequencies` |
| [`channels`](channels) | core.async: go blocks, `alts!`, a transducing pipeline |
| [`field-lab`](field-lab) | A linear model and a small neural network trained by gradient descent on three 2D datasets, backpropagation and all in Clorus over double arrays (`^doubles` hints, `areduce`, a `^:simd` update loop). `clorus run` writes `clorus-field.html`, a page replaying every fourth epoch's decision boundary; `clorus run -- --live` serves it from `clorus.http` to retrain on points you add |
| [`rust-interop`](rust-interop) | Calling a Rust crate of the project's own: functions, methods, `Option` and `Result`, `rust/try`, `:only`/`:rename`, inline Rust |
| [`async-demo`](async-demo) | Async Rust on smol called as it is: `async fn`s return Clorus futures, run at once; a stream of Rust values whose items keep their methods; one Rust value changed from many threads |
| [`serde`](serde) | serde's format crates called as they are, with no wrapper crate: Clorus data to JSON, TOML and RON and back, a round trip through each, and their parse errors |
| [`smol`](smol) | smol called as it is: the same Clojure code as the tokio demo on another runtime, plus `unblock` running a Clojure function on smol's thread pool, and a channel's receiver used both through its own methods (`.recv`, `.len`) and as a seq |
| [`pest`](pest) | pest called as it is: a grammar written in Clorus, compiled by `pest_meta` and run by `pest_vm`; a few lines of inline Rust (`rust/defn`) turn the borrowed parse tree into data, and plain Clojure evaluates it |
| [`gpui`](gpui) | Clorus Lab, gpui called as it is with the whole UI in Clorus: one window, a sidebar and three pages built from plain functions over one atom (a checklist with a progress bar, a counter drawing its history as bars, and word frequencies of a text drawn as bars), hover styles, and clicks changing the atom so gpui renders again. `clorus run -- --headless` drives the same view through gpui's test context and clicks through every page |
| [`snake`](snake) | A game: Snake in plain Clojure over one atom, drawn and driven by gpui. Arrow keys or WASD steer (a key press is gpui's `KeyDownEvent`, read as the Rust fields it has: `(.-key (.-keystroke event))`), each frame asks for the next and moves the snake when a step is due, and the food is placed by a seeded generator so every run is the same. `clorus run -- --headless` sends real key presses through gpui's test context |
| [`candle`](candle) | candle, Hugging Face's tensor library, called as it is: tensors from Clojure vectors, matmul and a softmax as methods, its errors as exceptions, and a linear model trained by gradient descent with candle's own autograd |
| [`buffers`](buffers) | Memory Rust owns, lent to a crate's `&[f32]` and `&mut [f32]` parameters instead of copied: a signal pipeline of ten plain Rust kernels run on buffers and on arrays with the same results, Rust's borrow rules checked as a buffer is lent, and a buffer read from Clorus as a collection. `clorus run -- --time` times the pipeline both ways |
| [`tokio`](tokio) | tokio called as it is, with no wrapper crate: timers, files, an `mpsc` channel destructured as `[tx rx]`, and a TCP server answering three clients, its bytes read into byte arrays |
| [`clojurust`](clojurust) | Another Clojure, written in Rust, used as a crate: a clojurust runtime evaluating Clojure source |
