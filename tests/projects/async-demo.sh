# examples/async-demo: async Rust on smol called as it is, its async fns
# returning Clorus futures; one Rust value changed from 8 threads.
$CLORUS run; echo "exit $?"
$CLORUS -q build; ./target/async-demo; echo "exit $?"
