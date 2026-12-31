# examples/buffers: buffers lent to a crate's slice parameters, the same
# pipeline on buffers and arrays, Rust's borrow rules, and a buffer read
# as a collection; in a run and an executable.
$CLORUS run; echo "exit $?"
$CLORUS -q build; ./target/buffers-demo; echo "exit $?"
