# Errors

How Clorus reports what went wrong, at compile time and at run time. The
goal is errors a programmer can act on at a glance: one problem, its exact
place in their code, why it happened and how to fix it. Clorus keeps
Clojure's behaviour (what throws, and when) and writes its own messages:
Clojure's error text comes from the JVM, which Clorus does not have.

## What we learn from

- **Rust** — one error, one exact span, a label on it, `note:` for why and
  `help:` for a fix; short by default with the full backtrace on request
  (`RUST_BACKTRACE`); error codes with a longer `--explain`; JSON output for
  editors; every independent error at once, without cascades.
- **jank** — compile errors with exact spans, "expanded from this macro",
  and a documentation page per error.
- **Clojure's well-known pain** — 80-line traces of compiler and
  `clojure.lang` internals; laziness moving the error away from its cause;
  macro expansions shown as code nobody wrote; JVM class names.

We ran the same programs through jank (alpha) and Clorus. jank's compile
errors are excellent. Its runtime errors point at a line with "(No column
info)", show no callers, dump its own C++ frames for an arity error, and an
uncaught `ex-info` aborts the process with its message and data lost. Clorus
at the start of this work printed runtime errors as a raw map, with no
location at all, and `(nth [1 2] 2)` with an empty message.

## Principles

1. **One error, its exact place.** File, line and column of the expression
   that failed, with the source shown and the failing part marked.
2. **Your code, not ours.** No compiler, runtime or stdlib internals unless
   asked for; no Java names (`java.lang.Long`, `[D`). Types are named as a
   Clorus programmer knows them: nil, long, double, string, keyword,
   vector, map, set, list, seq, function, array of longs.
3. **Why, and how to fix it.** A `note:` explains the cause, a `help:` gives
   a concrete fix when there is one.
4. **Short by default, complete on request.** `CLORUS_BACKTRACE=full`
   shows every frame.
5. **Free when nothing fails.** Locations are recorded on the error path
   only; correct code runs exactly as fast.

## Compile errors

```
error[E0101]: unable to resolve symbol `hh`
 --> src/area.clr:3:8
  |
2 | (defn area [w h]
3 |   (* w hh))
  |        ^^ not found in this scope
  |
  = help: a local with a similar name exists: `h`
```

- The span is the exact form: the symbol, the call, the binding.
- An error inside a macro's expansion points at the user's code that
  called the macro, labelled "in this expansion of `when-let`".
- `help:` suggestions: similar names in scope (locals, vars, aliases); a
  missing `:require` for a known namespace alias (`str/join`); the arities a
  function has, when it is called with another count.
- A file reports each independent error once; an error that follows from
  an earlier one is not reported.

## Runtime errors

```
error[E0302]: inc expects a number, got nil
 --> src/parse.clr:3:3
  |
3 |   (inc (get {:a 1} s))
  |   ^^^^ ---------------- this returned nil: :b is not a key
  |
  = help: give get a default, (get m k 0), or use (fnil inc 0)
  = in user/parse ← user/run (src/parse.clr:4:14) ← user/-main (src/parse.clr:5:28)
```

- **Location of the failing call**, line and column.
- **Callers**, one line, user code only; stdlib frames collapse to
  "… 3 frames in clojure.core".
- **The value explained**: where the bad value came from, when the compiler
  can say (the call that produced it).
- **Lazy seqs**: an error while realizing one shows where it was consumed
  and where it was created.
- **Arity**: the arities the function has, and where it is defined.
- **`ex-info`**: message, data, and the cause chain, most recent first, one
  line each with its location; never lost.

## Error kinds

Each error has a kind, in `ex-data` as `:clorus/kind`, that code can test:
`:cast`, `:arity`, `:index`, `:arithmetic` (overflow, divide by zero),
`:unresolved`, `:illegal-argument`, `:illegal-state`, `:unsupported`. A
`catch` of the Java class Clojure throws for it (`ClassCastException`,
`ArithmeticException`, `IndexOutOfBoundsException`, ...) catches the kind,
so portable Clojure code keeps working; only the printed text differs.

## Error codes and explanations

Every error has a code (`E0101`). `clorus explain E0101` prints the longer
explanation with an example of the mistake and its fix; the same text is a
page of the documentation.

## Machine output

`--error-format=json` prints each diagnostic as one JSON object (code,
message, spans with labels, notes, help), for editors and the language
server.

## How it works

- **Positions.** The reader records each list's line and column; as data
  (for macros) they are `:line` and `:column` metadata, as in Clojure. A form
  a macro builds without one takes the position of the macro call.
  Converting forms back to tokens keeps them, and the parser stores them on
  calls.
- **Compile errors** carry the position of the innermost failing form; the
  renderer finds the exact symbol inside it and prints the snippet.
- **Runtime locations.** Each place a compiled call can raise records, on
  its error path only, the function's name and the call's position into the
  exception as it passes. Nothing runs unless an exception is thrown.
- **One renderer** prints compile and runtime diagnostics alike, as text or
  JSON.

## Testing

Clorus's messages are its own, so they are not compared with Clojure's;
what an error *is* still is.

- **Behaviour against Clojure.** Tests that run on both compare whether
  something throws, when, and the error's kind: on Clojure the exception's
  class maps to a kind (`ClassCastException` to `:cast`,
  `ArithmeticException` to `:arithmetic`, `IndexOutOfBoundsException` to
  `:index`, ...); on Clorus it is `:clorus/kind`. The same file runs
  unchanged on both.
- **Wording against snapshots.** Each error case is a small program with
  its expected output stored beside it (`.stderr`): message, spans, labels,
  `help:` and trace, exactly. A change shows as a diff and is accepted on
  purpose (`--bless`), as rustc's UI tests do.

## Order of work

1. Positions through the reader, macro expansion and parser.
2. Compile errors rendered with snippets and `help:`.
3. Runtime locations and short traces; uncaught exceptions printed as
   diagnostics.
4. Clorus messages and error kinds in place of JVM text.
5. Explaining values, lazy-seq creation sites, error codes and
   `clorus explain`, JSON output.

The programs we compared with jank (unresolved symbol, `inc` of nil, wrong
arity, calling nil, index out of bounds, divide by zero, uncaught
`ex-info`, an error inside a lazy seq) are the acceptance cases.
