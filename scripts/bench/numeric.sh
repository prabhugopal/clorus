#!/usr/bin/env bash
# Run the numeric benchmarks (benchmarks/numeric) on Clorus, through the JIT
# and as a built executable, on plain Rust and, when `clojure` is installed,
# on Clojure; then print a Markdown table of the median times.
#
#   scripts/bench/numeric.sh [BENCHMARK ...]
#
# Each program runs every benchmark three times to warm up and five times
# measured, and reports the median and the result. A result that differs
# from Rust's is marked, since then the programs did not do the same work.
# CLORUS names the compiler (default: target/release/clorus).
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/../.." && pwd)
BENCH=$ROOT/benchmarks/numeric
CLORUS=${CLORUS:-$ROOT/target/release/clorus}
case $CLORUS in /*) ;; *) CLORUS=$PWD/$CLORUS ;; esac
export CLORUS_HOME=$ROOT
OUT=$(mktemp -d)
trap 'rm -rf "$OUT"' EXIT

echo "Clorus, JIT..." >&2
(cd "$BENCH" && "$CLORUS" -q run -- "$@") > "$OUT/jit"

echo "Clorus, built..." >&2
(cd "$BENCH" && "$CLORUS" -q build >&2 && ./target/numeric-bench "$@") > "$OUT/aot"

echo "Rust..." >&2
cargo build -q --release --manifest-path "$BENCH/rust/Cargo.toml" --target-dir "$BENCH/target/rust" >&2
"$BENCH/target/rust/release/numeric-bench" "$@" > "$OUT/rust"

if command -v clojure > /dev/null; then
    echo "Clojure..." >&2
    mkdir -p "$OUT/clj"
    cp "$BENCH/src/main.clrs" "$OUT/clj/main.clj"
    (cd "$OUT/clj" && clojure -Sdeps '{:paths ["."]}' -M -m main "$@") > "$OUT/clojure"
else
    : > "$OUT/clojure"
fi

awk -F'\t' '
    FNR == 1 { file++ }
    { ms[file, $1] = $2; result[file, $1] = $3; if (file == 3) order[++n] = $1 }
    END {
        print "| Benchmark | Clorus (JIT) | Clorus (built) | Rust | Clojure | Built / Rust |"
        print "|---|---:|---:|---:|---:|---:|"
        for (i = 1; i <= n; i++) {
            b = order[i]
            line = "| " b
            for (f = 1; f <= 4; f++) {
                cell = ((f, b) in ms) ? sprintf("%.0f ms", ms[f, b]) : ""
                if (cell != "" && result[f, b] != result[3, b]) cell = cell " (result differs)"
                line = line " | " cell
            }
            printf "%s | %.1f× |\n", line, ms[2, b] / ms[3, b]
        }
    }' "$OUT/jit" "$OUT/aot" "$OUT/rust" "$OUT/clojure"
