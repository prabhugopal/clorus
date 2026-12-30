# (set! *unchecked-math* :warn-on-boxed): a warning for each math call that
# boxes, as Clojure prints them (on stderr), when run and when built; the
# counted loop, compiled twice, is reported once.
$CLORUS -q run; echo "exit $?"
$CLORUS -q build; ./target/warn-on-boxed; echo "exit $?"
