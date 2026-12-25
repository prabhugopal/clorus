#!/usr/bin/env bash
# Measure what Rust interop costs a project as it is built and used:
#
#   cold      the first `clorus run` (fresh target/, crates already fetched)
#   warm      the same run again, nothing changed (every cache hit)
#   +1 call   a run after adding one new Rust call to the program
#   build     `clorus build` (the executable, linking the bridge statically)
#   exe       running that executable
#   repl #1   in the REPL, a first Rust call (the bridge built for it)
#   repl #2   then a new, different Rust call
#
# For each: wall time, and the compiler's peak resident memory (RSS). Then
# the size of target/ and how many bridge libraries a session loaded.
#
# Usage, from the repository root, after scripts/build/build.sh:
#   scripts/bench/interop-build.sh [PROJECT_DIR ...]
# PROJECT_DIR defaults to the Rust project tests (tests/projects/rust-*).
# Each runs in a copy under a temporary directory; nothing is changed here.

set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
CLORUS="$ROOT/target/release/clorus"
[ -x "$CLORUS" ] || { echo "no $CLORUS: run scripts/build/build.sh first" >&2; exit 1; }
export CLORUS_HOME="$ROOT"
# The REPL writes its history under $HOME: it gets a scratch HOME, so Cargo
# and rustup are pointed at the real ones.
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}"
export RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"

if [ "$#" -eq 0 ]; then
    set -- "$ROOT"/tests/projects/rust-bridge "$ROOT"/tests/projects/rust-serde
fi

# `measure LABEL CMD...`: run CMD, record "LABEL|seconds|peak MB|exit" in
# $RESULTS; its output goes to $WORK/LABEL.log.
measure() {
    local label=$1; shift
    local log="$WORK/${label// /_}.log" stats="$WORK/${label// /_}.time" code=0
    if [ "$(uname)" = "Darwin" ]; then
        /usr/bin/time -lp "$@" >"$log" 2>"$stats" || code=$?
        secs=$(awk '/^real/ {print $2}' "$stats")
        mb=$(awk '/maximum resident set size/ {printf "%.0f", $1/1048576}' "$stats")
    else
        /usr/bin/time -f "real %e\nmaxrss %M" "$@" >"$log" 2>"$stats" || code=$?
        secs=$(awk '/^real/ {print $2}' "$stats")
        mb=$(awk '/^maxrss/ {printf "%.0f", $2/1024}' "$stats")
    fi
    echo "$label|$secs|$mb|$code" >>"$RESULTS"
}

for project in "$@"; do
    name=$(basename "$project")
    WORK=$(mktemp -d "${TMPDIR:-/tmp}/clorus-bench-$name.XXXXXX")
    RESULTS="$WORK/results"
    : >"$RESULTS"
    cp -R "$project/." "$WORK/app/"
    cd "$WORK/app"

    measure "cold" "$CLORUS" run
    measure "warm" "$CLORUS" run
    # One new Rust call: an adapter the bridge has not built.
    printf '\n(println "bench" (rust/std::cmp::min 41 42))\n' >>src/main.clrs
    measure "+1 call" "$CLORUS" run
    measure "build" "$CLORUS" -q build
    measure "exe" "./target/$(awk -F'"' '/^name/ {print $2; exit}' Clorus.toml)"

    # The REPL: a clock reading around each of two Rust calls the program
    # does not make, read back from its output (the numbers of 13 digits
    # are the readings, in ms).
    mkdir -p "$WORK/home"
    printf '%s\n' '(System/currentTimeMillis)' '(rust/std::char::from-digit 7 10)' '(System/currentTimeMillis)' \
        '(rust/std::process::id)' '(System/currentTimeMillis)' ':quit' >"$WORK/repl.in"
    HOME="$WORK/home" measure "repl session" "$CLORUS" repl <"$WORK/repl.in"
    read -r -a at <<<"$(grep -oE '[0-9]{13}' "$WORK/repl_session.log" | tr '\n' ' ' || true)"
    if [ "${#at[@]}" -ge 3 ]; then
        echo "repl #1|$(awk -v a="${at[0]}" -v b="${at[1]}" 'BEGIN {printf "%.2f", (b - a) / 1000}')|-|0" >>"$RESULTS"
        echo "repl #2|$(awk -v a="${at[1]}" -v b="${at[2]}" 'BEGIN {printf "%.2f", (b - a) / 1000}')|-|0" >>"$RESULTS"
    fi

    target_size=$(du -sh target 2>/dev/null | awk '{print $1}')
    libraries=$(find target -name 'libclorus_bridge*' \( -name '*.dylib' -o -name '*.so' \) 2>/dev/null | wc -l | tr -d ' ')

    echo
    echo "## $name"
    echo
    echo "| Step | Wall (s) | Peak RSS (MB) | Exit |"
    echo "|---|---:|---:|---:|"
    while IFS='|' read -r label secs mb code; do
        echo "| $label | $secs | $mb | $code |"
    done <"$RESULTS"
    echo
    echo "target/: $target_size; bridge libraries built: $libraries"
    echo "(logs: $WORK)"
    cd "$ROOT"
done
