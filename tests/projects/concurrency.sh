# examples/concurrency: Clojure code only, printing what real Clojure prints; run, then
# built into an executable.
$CLORUS -q run; echo "exit $?"
$CLORUS -q build; ./target/concurrency; echo "exit $?"
