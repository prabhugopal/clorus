# examples/candle: candle called as it is: tensors from Clojure vectors,
# their operations, a softmax, and a model trained with candle's autograd;
# in a run and an executable.
$CLORUS run; echo "exit $?"
$CLORUS -q build; ./target/candle-demo; echo "exit $?"
