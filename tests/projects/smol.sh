# examples/smol: smol called as it is: timers, files, a channel whose
# receiver is a stream that keeps its methods, unblock, and a TCP server
# answering three clients; in a run and an executable.
$CLORUS run; echo "exit $?"
$CLORUS -q build; ./target/smol-demo; echo "exit $?"
