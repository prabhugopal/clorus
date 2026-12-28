# examples/serde: serde's format crates called as they are: Clorus data to
# and from JSON, TOML and RON, and their errors; in a run and an executable.
$CLORUS run; echo "exit $?"
$CLORUS -q build; ./target/serde-demo; echo "exit $?"
