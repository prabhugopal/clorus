# examples/async-demo: async Rust on smol behind plain functions, called
# from Clorus futures at once; one Rust value changed from 8 threads.
$CLORUS run; echo "exit $?"
$CLORUS -q build; ./target/async-demo; echo "exit $?"
