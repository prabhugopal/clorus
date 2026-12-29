# examples/word-count: a command-line tool, on its sample text and on a
# file, run and then built into an executable.
printf 'one two two three three three\n' > words.txt
$CLORUS -q run; echo "exit $?"
$CLORUS -q run -- words.txt 2; echo "exit $?"
$CLORUS -q build; ./target/word-count words.txt 1; echo "exit $?"
