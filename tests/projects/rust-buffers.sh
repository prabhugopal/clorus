# Buffers lent to Rust slice parameters: no copy, Rust's borrow rules
# checked as they are lent, and no deadlock between threads lending in
# different orders; in a run and an executable.
$CLORUS run; echo "exit $?"
$CLORUS -q build; ./target/rust-buffers; echo "exit $?"
