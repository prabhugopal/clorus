# Rust values Clojure code holds: tuples as vectors, byte arrays as Rust's
# bytes (written back when Rust writes them), async methods borrowing their
# value, and a generic function given a value of a type the program makes;
# in a run, a warm run and an executable.
$CLORUS run; echo "exit $?"
$CLORUS run; echo "exit $?"
$CLORUS -q build; ./target/rust-values; echo "exit $?"
