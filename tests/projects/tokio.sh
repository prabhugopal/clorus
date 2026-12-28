# examples/tokio: tokio called as it is: timers, files, an mpsc channel
# and a TCP server answering three clients; in a run and an executable.
$CLORUS run; echo "exit $?"
$CLORUS -q build; ./target/tokio-demo; echo "exit $?"
