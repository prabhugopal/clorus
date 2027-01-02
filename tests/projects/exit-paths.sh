# How a run ends: output is all there, flushed once, however the program
# ends; the exit status is the program's. A run that succeeds leaves its
# compiler and JIT to the process's end to free; one that fails frees them.
show() { printf '[%s]\n' "$(cat "$1")"; }

$CLORUS -q run > out.txt; echo "exit $?"; show out.txt
$CLORUS -q run -- a b | cat; echo; echo "exit ${PIPESTATUS[0]}"
$CLORUS -q run src/throws.clrs > out.txt 2> err.txt; echo "exit $?"; show out.txt; grep -c "boom" err.txt
$CLORUS -q run src/exits.clrs > out.txt; echo "exit $?"; show out.txt
$CLORUS -q run src/bad.clrs > out.txt 2> err.txt; echo "exit $?"; show out.txt; grep -c "undefined-thing" err.txt
$CLORUS -q build; echo "exit $?"; ./target/exit-paths x > out.txt; echo "exit $?"; show out.txt
