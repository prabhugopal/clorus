# `clorus run --repl`: -main runs (with its arguments) on the main thread
# with the event loop, then the REPL works in the running program: its
# state is there, and a function redefined takes effect. macOS only so
# far: elsewhere it says so (run-repl.out), on macOS run-repl.darwin.out.
$CLORUS -q run --repl one "two words" < input.txt > repl.out 2>&1; code=$?
cat repl.out; echo "exit $code"
$CLORUS -q run --aot --repl 2>&1 | head -2; echo "exit ${PIPESTATUS[0]}"
