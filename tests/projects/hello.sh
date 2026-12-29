# examples/hello: -main and its arguments, run and then built into an
# executable.
$CLORUS -q run; echo "exit $?"
$CLORUS -q run -- Ana Ben; echo "exit $?"
$CLORUS -q build; ./target/hello Cleo; echo "exit $?"
