# Async calls into a crate that uses tokio: run on tokio's runtime, which
# the bridge starts because the crate depends on tokio; in a run and in an
# executable.
$CLORUS run; echo "exit $?"
$CLORUS -q build; ./target/rust-async-tokio; echo "exit $?"
