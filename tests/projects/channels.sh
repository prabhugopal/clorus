# examples/channels: core.async's go blocks, alts! and a transducing
# pipeline, run and then built into an executable.
$CLORUS -q run; echo "exit $?"
$CLORUS -q build; ./target/channels; echo "exit $?"
