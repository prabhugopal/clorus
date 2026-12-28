# examples/pest: pest called as it is: a grammar written in Clorus, its
# parse trees as Clojure data, evaluated; in a run and an executable.
$CLORUS run; echo "exit $?"
$CLORUS -q build; ./target/pest-demo; echo "exit $?"
