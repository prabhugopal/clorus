# Native parking implementation status

Updated 2026-10-07. This is an implementation checkpoint, not a claim of full
core.async compatibility or production readiness. The target design remains
[Foundation parity execution spec, section 9](FOUNDATION_PARITY_EXECUTION_SPEC.md#9-coreasync-strategy).

## Implemented subset

The compiler now builds one control-flow graph for each `go` body, shared by
JIT and AOT. It supports `<!`, `>!`, and single-argument `alts!` in nested
`let`/`do`/`if`, loop/recur, ordinary call operands, and collection expressions.
Basic vector/map destructuring uses the normal compiler's pattern machinery.

```clojure
(go (<! input))
(go (>! output 42))
(go (alts! [input [output 42]]))

;; Sequential bindings and destructuring after suspension.
(go (let [base (+ offset 1)
          [value source] (alts! [left right])]
      (+ base value)))

;; A parked condition and nested branch body.
(go (if (<! ready)
      (let [value (<! input)] (>! output (+ value 1)))
      :skipped))

;; Recur updates all loop parameters together; back-edges use bounded stack.
(go (loop [remaining 4 total 0]
      (if (> remaining 0)
        (let [value (<! input)]
          (recur (- remaining 1) (+ total value)))
        total)))
```

This replaces the previous shape-specific direct/chained/conditional emitters.
`go_plan.rs` owns source control flow and lexical slot identities;
`go_machine.rs` emits one native state function. A snapshot contains the resume
state and owned references to slots; loop back-edges are native branches, not
recursive calls. Scope maps keep shadowed names distinct. Eager operands are
evaluated once in source order, including when one of them suspends.

A suspended operation resides in channel queues and does not occupy a worker.
The first state and later resumptions execute on the worker pool. The native
scheduler publishes completion only after the final state function returns.
Non-nil results are put on the result channel; nil completes without a message.
The result channel closes on success or runtime-exception completion. Exception
wrappers continue to propagate to a consumer taking the result.

This is still not arbitrary-expression coverage: suspension across `try` /
`finally`, dynamic `binding`, `dosync`, and `letfn` scopes is explicitly rejected.
Vector `:as` and map `:or` pattern extensions are not implemented in this planner.
Nested functions, nested go blocks, quoted data, and delayed bodies are separate
boundaries; parking in an ordinary function does not become legal because its
definition appears inside `go`.

### Native select contract in this checkpoint

- `alts!` accepts a nonempty vector of channel takes or `[channel value]` puts.
- All alternatives are validated before any channel mutation; malformed
  alternatives and nil puts resume with a runtime exception.
- A shared selection token allows exactly one alternative to commit. For a
  rendezvous between two selections, both tokens commit together or neither
  commits. Alternatives from the same selection cannot rendezvous with each other.
- The result is `[value winning-channel]` for a take or `[accepted?
  winning-channel]` for a put. The result retains the actual channel identity.
- Losing registrations are removed before the continuation is scheduled.
  Retained operation values and channel references are released after cleanup.
- Closed, drained takes select nil. Rejected puts select false. Buffered values
  already accepted before close remain available to takes.
- The starting alternative rotates between registrations. There are no
  `:priority` or `:default` options yet, and no starvation-freedom claim.
- Validation failures propagate to the go result channel before binding the
  resumed value or executing a subsequent state. This is not yet exception
  handler/finally lowering across suspension.

### Synchronization and ownership

Channel state is guarded by one mutex. Selection claims occur while holding
that mutex. Pairing two selection tokens locks them in increasing token-ID
order. Cleanup runs after the channel lock is released and holds at most one
channel lock at a time. Compiled continuations never run under a channel lock.

A selection owns its operation references and one `ParkedTask`; the task owns
its capture vector and result-channel reference. A winning claim transfers the
task exactly once. Runtime tests check that cancelled alternatives, values,
captures, and channel references are released after completion. Machine slots
retain their values, release replaced values, and release restored references
on every exit. Intermediate snapshot vectors are released too. The continuation
ABI returns null when suspended or an owned Value when complete; the scheduler
releases the latter after publishing it.

The REPL tracks a shared lifetime lease across every suspension of a compiled
`go` task. It keeps prior MCJIT engines while any compiled go lease is active
and prunes them after the last such task completes. If the REPL itself is
dropped while a task is still parked, it intentionally leaks those engine
handles rather than unmapping code a worker could resume. This lifetime path
still needs stress and teardown validation.

That is not a whole-compiler leak-freedom result. General `compile_expr` return
values still have mixed borrowed/owned contracts; machine slots retain them
conservatively. Expression-temporary ownership needs a broader compiler audit.
Snapshots also conservatively retain all slots, without a live-slot analysis.

## Regressions addressed

1. A producer could already be waiting on an unbuffered channel when a parked
   take registered. Registration now wakes `not_full` under the same channel
   mutex. A runtime regression exercises both blocking and timed producers;
   the multi-state combined language test is retained rather than split to
   hide the scheduling interaction.
2. An invalid select could resume a bound or chained continuation and execute
   its suffix, swallowing the exception. Every resume checks for an exception
   before binding its value or running user code. The graph also guards ordinary
   expression evaluation, so failed conditions, binding values, and recur
   arguments stop later side effects.
3. Initial go expressions no longer execute inline in the caller. All graph
   bodies are scheduled, including nonparking prefixes and nonparking bodies.
4. Results close after completion, and loop shadowing/recur state is explicit
   rather than relying on allocas from a discarded caller frame.
5. The blocking `alts!!` scan releases each owned channel lookup on every
   unsuccessful iteration. When it selects a value, it releases the temporary
   vector versions and the local value/channel references after the result
   vector has retained them.

## Validation

Local host: macOS x86-64. Linux execution and CI results are not established by
these local runs.

Results for this checkpoint:

- Runtime unit tests: 114 passed, one ignored, in both debug and release.
- Codegen unit tests: 39 passed.
- The earlier select checkpoint passed 26 channel tests on each of ten runs.
- Repeated graph-level JIT/AOT validation passed 72 executions: the twelve files
  below in both modes over three rounds, with 40-second per-process timeouts.
  A final rebuilt-CLI check passed another 24 executions of the same files in
  both modes. This is focused validation, not a full-suite result.
- The subsequent REPL lifetime-lease and blocking-select ownership changes
  passed `cargo check -p clorus-repl`. The runtime/codegen test counts and
  language executions above predate those follow-up changes.

```sh
cargo test -p clorus-runtime --lib
cargo test -p clorus-runtime --release --lib
cargo test -p clorus-codegen --lib

CLORUS_HOME="$PWD" ./target/debug/clorus run tests/language/test-go-parking-alts.clr
CLORUS_HOME="$PWD" ./target/debug/clorus run --legacy-run tests/language/test-go-parking-alts.clr
```

`--legacy-run` compiles and links an executable: it is the AOT compile/run path.
Run the same two modes for these regression files:

- `test-channel-rendezvous.clr`
- `test-go-parking.clr`
- `test-go-parking-chain.clr`
- `test-go-parking-close.clr`
- `test-go-parking-stress.clr`
- `test-go-parking-alts.clr`
- `test-go-parking-alts-errors.clr`
- `test-go-parking-alts-stress.clr`
- `test-go-state-machine.clr`
- `test-go-state-machine-loop.clr`
- `test-go-state-machine-errors.clr`
- `test-go-state-machine-stress.clr`

The select stress case parks 1,024 compiled tasks with losing alternatives.
The graph stress case runs 256 tasks through four loop/parking iterations each;
other regressions cover nested loops, simultaneous recur swaps, shadowing,
expression evaluation order, destructuring, error exits, and result closure.
Runtime coverage additionally checks simultaneous producers, close versus put,
concurrent selects on opposite channels, duplicate alternatives, buffered
admission, all-input validation, and post-completion reference counts.
These finite tests support the implemented subset; they do not prove all
possible schedules safe or establish a production soak-test budget.

## Still open before calling core.async complete

1. Extend the shared graph to exception/finally scopes and dynamic binding
   conveyance. Preserve cleanup and binding lifetimes across every resume.
2. Complete expression-temporary ownership, snapshot live-slot analysis,
   destructuring extensions, and the error-reporting policy for unobserved tasks.
3. Complete select options, fairness policy, timeouts, and explicit cancellation.
   Losing-alternative cleanup is implemented; cancelling an entire pending task
   is not. Pending selections retain the channels they operate on.
4. Align blocking and parking API contracts. `alts!!` still uses its older
   take-only path; it does not share the new mixed-operation select machinery.
   Buffer policies, default channel capacity, and close behavior require parity
   review rather than being assumed compatible.
5. Stress the new REPL JIT lifetime lease across repeated suspensions, nested go
   tasks, long sessions, and teardown; validate contention/shutdown and
   Linux/macOS optimized builds in CI.
6. Build the higher-level library surface (`pipe`, `pipeline`, `mult`, `pub`,
   `mix`, transducer-aware channels) on the settled primitives.

Completing this subsystem still leaves independent language/stdlib parity,
interop, tooling, and release-readiness gates.
