# Clorus data where Rust takes or gives serde data: maps into structs,
# data into `T: Serialize`, and a `T: Deserialize` its caller chooses back
# as data; in a run, a warm run and an executable.
$CLORUS run; echo "exit $?"
$CLORUS run; echo "exit $?"
$CLORUS -q build; ./target/rust-serde; echo "exit $?"
