#!/bin/bash
# How much of Clojure 1.12's clojure.core Clorus has: resolves, in a Clorus
# program, every var tests/coverage/clojure-core-1.12.txt marks `core`, and
# prints the counts docs/CORE_COVERAGE.md reports and the names missing.
#
#   scripts/core-coverage.sh           counts and missing names
#   CLORUS_BIN=path/to/clorus ...      a clorus other than target/release
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
list="$root/tests/coverage/clojure-core-1.12.txt"
clorus="${CLORUS_BIN:-$root/target/release/clorus}"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

core=$(grep -v '^#' "$list" | awk -F'\t' '$2 == "core" {print $1}')
{
  echo '(ns user)'
  printf '(def names ['
  while IFS= read -r name; do
    # A Clojure string literal of the name.
    printf '"%s" ' "$(printf '%s' "$name" | sed 's/\\/\\\\/g; s/"/\\"/g')"
  done <<< "$core"
  echo '])'
  echo '(defn -main [] (doseq [n names] (when-not (resolve (symbol "clojure.core" n)) (println "MISSING" n))))'
} > "$work/coverage.clrs"

# Run in the test suite's project (tests/Clorus.toml).
missing=$(cd "$root/tests" && CLORUS_HOME="$root" CLORUS_TARGET_DIR="$work/target" CLORUS_ENTRY_FILE="$work/coverage.clrs" \
  "$clorus" run 2>&1 | sed -n 's/^MISSING //p')

count() { grep -v '^#' "$list" | awk -F'\t' -v s="$1" '$2 == s' | wc -l | tr -d ' '; }
total=$(grep -vc '^#' "$list")
missing_count=$(printf '%s' "$missing" | grep -c . || true)
present=$(( $(count core) - missing_count + $(count form) ))

echo "clojure.core total:          $total"
echo "present in Clorus:           $present"
echo "missing, to implement:       $missing_count"
echo "missing, JVM-only (excluded): $(count excluded)"
if [ -n "$missing" ]; then
  echo
  echo "missing:"
  printf '%s\n' "$missing" | tr '\n' ' '
  echo
fi
